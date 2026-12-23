import AVFoundation
import CoreMedia
import Foundation
import OlazCore
import os
import VideoToolbox

// The video half of a call in Rust (`RustCalls`): camera, H.264 and the peer's picture, all from macOS. `olaz-call`
// wants and gives H.264 in Annex-B (start codes), macOS works with length-prefixed NAL units.

enum H264 {
    static let startCode = Data([0, 0, 0, 1])

    /// The NAL units of an Annex-B frame, without start codes.
    static func nalUnits(_ annexB: Data) -> [Data] {
        let bytes = [UInt8](annexB)
        var units: [Data] = []
        var start: Int?
        var i = 0
        while i + 2 < bytes.count {
            guard bytes[i] == 0, bytes[i + 1] == 0, bytes[i + 2] == 1 else { i += 1; continue }
            if let start {
                // A four-byte start code begins with one zero more. No NAL unit ends with a zero byte.
                var end = i
                while end > start, bytes[end - 1] == 0 { end -= 1 }
                units.append(Data(bytes[start..<end]))
            }
            start = i + 3
            i += 3
        }
        if let start, start < bytes.count { units.append(Data(bytes[start...])) }
        return units.filter { !$0.isEmpty }
    }

    static func type(_ unit: Data) -> UInt8 { (unit.first ?? 0) & 0x1f }

    /// The format of a stream from its parameter sets (NAL types 7 and 8).
    static func format(sps: Data, pps: Data) -> CMVideoFormatDescription? {
        var format: CMVideoFormatDescription?
        let status = sps.withUnsafeBytes { (sps: UnsafeRawBufferPointer) in
            pps.withUnsafeBytes { (pps: UnsafeRawBufferPointer) -> OSStatus in
                guard let spsBase = sps.bindMemory(to: UInt8.self).baseAddress,
                      let ppsBase = pps.bindMemory(to: UInt8.self).baseAddress else { return -1 }
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: nil, parameterSetCount: 2, parameterSetPointers: [spsBase, ppsBase],
                    parameterSetSizes: [sps.count, pps.count], nalUnitHeaderLength: 4, formatDescriptionOut: &format)
            }
        }
        return status == noErr ? format : nil
    }

    /// One frame for the display layer, shown as soon as it is decoded.
    static func sample(_ units: [Data], format: CMVideoFormatDescription) -> CMSampleBuffer? {
        var body = Data()
        for unit in units {
            withUnsafeBytes(of: UInt32(unit.count).bigEndian) { body.append(contentsOf: $0) }
            body.append(unit)
        }
        var block: CMBlockBuffer?
        guard !body.isEmpty,
              CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: body.count, blockAllocator: nil,
                                                 customBlockSource: nil, offsetToData: 0, dataLength: body.count,
                                                 flags: kCMBlockBufferAssureMemoryNowFlag, blockBufferOut: &block) == noErr,
              let block,
              body.withUnsafeBytes({ bytes in
                  bytes.baseAddress.map { CMBlockBufferReplaceDataBytes(with: $0, blockBuffer: block, offsetIntoDestination: 0, dataLength: body.count) }
              }) == noErr else { return nil }
        var sample: CMSampleBuffer?
        var size = body.count
        guard CMSampleBufferCreateReady(allocator: nil, dataBuffer: block, formatDescription: format, sampleCount: 1,
                                        sampleTimingEntryCount: 0, sampleTimingArray: nil, sampleSizeEntryCount: 1,
                                        sampleSizeArray: &size, sampleBufferOut: &sample) == noErr, let sample else { return nil }
        if let list = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true) as? [NSMutableDictionary] {
            list.first?[kCMSampleAttachmentKey_DisplayImmediately as String] = true
        }
        return sample
    }

    /// An encoder's frame in Annex-B; a key frame carries its parameter sets, so a decoder can begin there.
    static func annexB(_ sample: CMSampleBuffer) -> Data? {
        guard let block = CMSampleBufferGetDataBuffer(sample) else { return nil }
        var body = Data(count: CMBlockBufferGetDataLength(block))
        let length = body.count
        guard length > 0, body.withUnsafeMutableBytes({ bytes in
            bytes.baseAddress.map { CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: $0) }
        }) == noErr else { return nil }

        var out = Data()
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[String: Any]]
        let isKey = attachments?.first?[kCMSampleAttachmentKey_NotSync as String] as? Bool != true
        if isKey, let format = CMSampleBufferGetFormatDescription(sample) {
            for index in 0..<2 {
                var pointer: UnsafePointer<UInt8>?
                var size = 0
                guard CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, parameterSetIndex: index, parameterSetPointerOut: &pointer,
                                                                         parameterSetSizeOut: &size, parameterSetCountOut: nil,
                                                                         nalUnitHeaderLengthOut: nil) == noErr, let pointer else { return nil }
                out += startCode
                out.append(pointer, count: size)
            }
        }
        var at = 0
        while at + 4 <= length {
            let size = body[at..<at + 4].reduce(0) { $0 << 8 | Int($1) }
            guard size > 0, at + 4 + size <= length else { return nil }
            out += startCode
            out += body[at + 4..<at + 4 + size]
            at += 4 + size
        }
        return out
    }
}

/// H.264 as Zalo's phones take it: baseline, no reordering. Pictures of another size are scaled to the session's.
final class H264Encoder {
    private let session: VTCompressionSession
    private let output: @Sendable (Data, CMTime) -> Void
    /// The encoder left out a frame that had to be a key frame.
    private let owesKey = OSAllocatedUnfairLock(initialState: false)

    /// The low-latency encoder tells in its parameter sets that no frame waits for a later one; without that a phone may
    /// hold back several. The SDK promises it for High profiles only, so one frame shows whether it makes baseline.
    private static let hasLowLatency: Bool = {
        let frames = OSAllocatedUnfairLock(initialState: [Data]())
        var image: CVPixelBuffer?
        CVPixelBufferCreate(nil, 640, 480, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                            [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary, &image)
        guard let image, let encoder = H264Encoder(width: 640, height: 480, lowLatency: true, output: { frame, _ in
            frames.withLock { $0.append(frame) }
        }) else { return false }
        encoder.encode(image, at: .zero, key: true)
        encoder.finish()
        let sps = frames.withLock { $0.first }.flatMap { H264.nalUnits($0).first { H264.type($0) == 7 } }
        return sps.map { $0.count > 1 && [UInt8]($0)[1] == 66 } ?? false
    }()

    /// The size to send a camera's picture in: its shape, at most 480 high (or wide, when upright), in whole blocks of 16.
    /// More does not fit the 1.5 Mbit/s of a call: 1920x1080 stood sharp and smeared with every movement.
    ///
    /// shortcut: one size for every bit rate; make it smaller below about 500 kbit/s when calls over poor lines smear.
    static func sentSize(of filmed: CMVideoDimensions) -> CMVideoDimensions {
        let scale = min(1, 480 / Double(max(1, min(filmed.width, filmed.height))))
        func blocks(_ side: Int32) -> Int32 { max(16, Int32((Double(side) * scale / 16).rounded(.down)) * 16) }
        return CMVideoDimensions(width: blocks(filmed.width), height: blocks(filmed.height))
    }

    /// Bits a second. Can change while the camera runs.
    var bitRate: Int {
        didSet { if bitRate != oldValue { applyBitRate() } }
    }

    convenience init?(width: Int32, height: Int32, bitRate: Int = 1_000_000, output: @escaping @Sendable (Data, CMTime) -> Void) {
        self.init(width: width, height: height, bitRate: bitRate, lowLatency: Self.hasLowLatency, output: output)
    }

    private init?(width: Int32, height: Int32, bitRate: Int = 1_000_000, lowLatency: Bool, output: @escaping @Sendable (Data, CMTime) -> Void) {
        let specification = lowLatency ? [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true] as CFDictionary : nil
        var created: VTCompressionSession?
        guard VTCompressionSessionCreate(allocator: nil, width: width, height: height, codecType: kCMVideoCodecType_H264,
                                         encoderSpecification: specification, imageBufferAttributes: nil, compressedDataAllocator: nil,
                                         outputCallback: nil, refcon: nil, compressionSessionOut: &created) == noErr,
              let created else { return nil }
        session = created
        self.output = output
        self.bitRate = bitRate
        let properties: [CFString: Any] = [
            kVTCompressionPropertyKey_RealTime: true,
            kVTCompressionPropertyKey_ProfileLevel: lowLatency ? kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel : kVTProfileLevel_H264_Baseline_AutoLevel,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_ExpectedFrameRate: 30,
            // Rare: a key frame takes the bits of many others, and the peer asks for one when it needs it.
            kVTCompressionPropertyKey_MaxKeyFrameInterval: 300,
        ]
        for (key, value) in properties {
            // An encoder without one of these still works.
            VTSessionSetProperty(session, key: key, value: value as CFTypeRef)
        }
        applyBitRate()
    }

    private func applyBitRate() {
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AverageBitRate, value: bitRate as CFNumber)
        // At most half as much again in any second, so that a key frame does not clog the line. The low-latency encoder
        // keeps to its rate by itself and ignores this.
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_DataRateLimits, value: [bitRate / 8 * 3 / 2, 1] as CFArray)
    }

    deinit { VTCompressionSessionInvalidate(session) }

    func encode(_ image: CVPixelBuffer, at time: CMTime, key: Bool) {
        let isKey = owesKey.withLock { owed -> Bool in
            defer { owed = false }
            return key || owed
        }
        let options = isKey ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        let (output, owesKey) = (output, owesKey)
        VTCompressionSessionEncodeFrame(session, imageBuffer: image, presentationTimeStamp: time, duration: .invalid,
                                        frameProperties: options, infoFlagsOut: nil) { status, _, sample in
            guard status == noErr, let sample, let frame = H264.annexB(sample) else {
                if isKey { owesKey.withLock { $0 = true } }
                return
            }
            output(frame, time)
        }
    }

    func finish() { VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid) }
}

/// The camera of a call: encodes what it films and shows it in `session`'s preview.
final class CallCameraCapture: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    let session = AVCaptureSession()
    /// The camera stopped by itself.
    private let lost: @Sendable () -> Void
    private let log: @Sendable (String) -> Void
    /// Starting and stopping block, and must not wait for the queue that takes the pictures.
    private let control = DispatchQueue(label: "app.olaz.call-camera.control")
    private let pictures = DispatchQueue(label: "app.olaz.call-camera")
    /// The `uniqueID` of the camera the user chose. Only on `control`.
    private var chosen: String?
    /// Both only on `pictures`.
    private var target: CoreCallCamera?
    private var encoder: H264Encoder?
    /// The size of the camera's pictures that `encoder` was made for.
    private var source = CMVideoDimensions(width: 0, height: 0)
    /// For the log, since the last line: pictures taken and dropped, and how old they were on arrival, in seconds.
    private var tally = (taken: 0, dropped: 0, age: 0.0, oldest: 0.0, since: 0.0)

    init(lost: @escaping @Sendable () -> Void, log: @escaping @Sendable (String) -> Void) {
        self.lost = lost
        self.log = log
        super.init()
        for name in [AVCaptureSession.runtimeErrorNotification, AVCaptureDevice.wasDisconnectedNotification] {
            NotificationCenter.default.addObserver(self, selector: #selector(cameraFailed(_:)), name: name, object: nil)
        }
    }

    @objc private func cameraFailed(_ note: Notification) {
        let isOurs = note.object as? AVCaptureSession === session
        let device = (note.object as? AVCaptureDevice)?.uniqueID
        control.async { [self] in
            let used = session.inputs.compactMap { ($0 as? AVCaptureDeviceInput)?.device.uniqueID }
            guard isOurs || device.map(used.contains) == true else { return }
            lost()
        }
    }

    static var devices: [AVCaptureDevice] {
        AVCaptureDevice.DiscoverySession(deviceTypes: [.builtInWideAngleCamera, .external, .continuityCamera],
                                         mediaType: .video, position: .unspecified).devices
    }

    /// Films with this camera from now on, nil for the system's choice, which also stands in while the camera is away.
    func choose(_ id: String?) {
        control.async { [self] in
            chosen = id
            let old = session.inputs.first
            guard session.isRunning, let device, (old as? AVCaptureDeviceInput)?.device.uniqueID != device.uniqueID else { return }
            session.beginConfiguration()
            session.inputs.forEach(session.removeInput)
            let changed = add(device)
            // Rather the picture there was than none.
            if !changed, let old, session.canAddInput(old) { session.addInput(old) }
            session.commitConfiguration()
            log("camera changed=\(changed) iPhone=\(device.isContinuityCamera)")
        }
    }

    /// Only on `control`.
    private var device: AVCaptureDevice? { chosen.flatMap(AVCaptureDevice.init(uniqueID:)) ?? .default(for: .video) }

    /// Only on `control`, while the session is being configured.
    private func add(_ device: AVCaptureDevice) -> Bool {
        // What the camera before was asked for may be nothing this one has.
        session.sessionPreset = .high
        guard let input = try? AVCaptureDeviceInput(device: device), session.canAddInput(input) else { return false }
        session.addInput(input)
        // Only a wish: an iPhone gives 1920x1080 all the same. `H264Encoder` makes the size that is sent.
        if session.canSetSessionPreset(.hd1280x720) { session.sessionPreset = .hd1280x720 }
        return true
    }

    /// Blocks until the camera runs. False without one, or without permission.
    func start(_ target: CoreCallCamera) -> Bool {
        control.sync {
            guard AVCaptureDevice.authorizationStatus(for: .video) == .authorized, let device else { return false }
            let output = AVCaptureVideoDataOutput()
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange]
            output.alwaysDiscardsLateVideoFrames = true
            output.setSampleBufferDelegate(self, queue: pictures)
            session.beginConfiguration()
            clear()
            let fits = add(device) && session.canAddOutput(output)
            if fits { session.addOutput(output) }
            session.commitConfiguration()
            guard fits else { return false }
            log("camera iPhone=\(device.isContinuityCamera)")
            pictures.sync {
                self.target = target
                tally = (0, 0, 0, 0, Self.now)
            }
            session.startRunning()
            // Holds neither the camera nor this call when it did not start.
            if !session.isRunning { release() }
            return session.isRunning
        }
    }

    func stop() { control.async { [self] in release() } }

    /// Only on `control`.
    private func release() {
        session.stopRunning()
        session.beginConfiguration()
        clear()
        session.commitConfiguration()
        pictures.sync { (target, encoder, source) = (nil, nil, CMVideoDimensions(width: 0, height: 0)) }
    }

    private func clear() {
        session.inputs.forEach(session.removeInput)
        session.outputs.forEach(session.removeOutput)
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard let target, let image = CMSampleBufferGetImageBuffer(sample) else { return }
        let bitRate = Int(target.bitRate())
        let filmed = CMVideoDimensions(width: Int32(CVPixelBufferGetWidth(image)), height: Int32(CVPixelBufferGetHeight(image)))
        let isNew = filmed.width != source.width || filmed.height != source.height
        if encoder == nil || isNew {
            source = filmed
            let size = H264Encoder.sentSize(of: filmed)
            if isNew { log("camera \(filmed.width)x\(filmed.height) sent=\(size.width)x\(size.height)") }
            encoder = H264Encoder(width: size.width, height: size.height, bitRate: bitRate) { frame, time in
                target.send(annexb: frame, captureUs: UInt64(max(0, time.seconds) * 1_000_000))
            }
        }
        encoder?.bitRate = bitRate
        // The time it came, not the time it was filmed: an iPhone's pictures come 30 to 300 ms late, never the same, and
        // the peer would take that for a restless line and hold every picture back. ZaloCall does the same.
        let now = CMClockGetTime(CMClockGetHostTimeClock())
        encoder?.encode(image, at: now, key: target.takeKeyFrameWanted())
        note(age: (now - CMSampleBufferGetPresentationTimeStamp(sample)).seconds)
    }

    func captureOutput(_ output: AVCaptureOutput, didDrop sample: CMSampleBuffer, from connection: AVCaptureConnection) { tally.dropped += 1 }

    private static var now: Double { CMClockGetTime(CMClockGetHostTimeClock()).seconds }

    /// One line in ten seconds: a late or slow camera looks like a bad line to the peer.
    private func note(age: Double) {
        tally.taken += 1
        tally.age += age
        tally.oldest = max(tally.oldest, age)
        let time = Self.now - tally.since
        guard time >= 10 else { return }
        log(String(format: "camera fps=%.1f dropped=%d age_ms=%.0f oldest_ms=%.0f",
                   Double(tally.taken) / time, tally.dropped, tally.age / Double(tally.taken) * 1000, tally.oldest * 1000))
        tally = (0, 0, 0, 0, Self.now)
    }
}

/// Draws the peer's video: the layer decodes H.264 itself.
final class CallPeerVideo: @unchecked Sendable {
    let layer = AVSampleBufferDisplayLayer()
    private let renderer: AVSampleBufferVideoRenderer
    /// Set on the call's receiving thread, forgotten on the main thread.
    private var format: CMVideoFormatDescription?
    private let lock = NSLock()

    @MainActor init(gravity: AVLayerVideoGravity = .resizeAspect) {
        layer.videoGravity = gravity
        renderer = layer.sampleBufferRenderer
    }

    /// False asks the peer for a key frame.
    func show(_ annexB: Data, key: Bool) -> Bool {
        let units = H264.nalUnits(annexB)
        if let sps = units.first(where: { H264.type($0) == 7 }), let pps = units.first(where: { H264.type($0) == 8 }) {
            let new = H264.format(sps: sps, pps: pps)
            lock.withLock { format = new ?? format }
        }
        if renderer.status == .failed || renderer.requiresFlushToResumeDecoding {
            renderer.flush()
            if !key { return false }
        }
        guard let format = lock.withLock({ format }), let sample = H264.sample(units.filter { ![7, 8, 9].contains(H264.type($0)) }, format: format) else { return false }
        renderer.enqueue(sample)
        return true
    }

    /// Takes the last picture off the screen. The next call's video has to begin with a key frame of its own.
    func clear() {
        lock.withLock { format = nil }
        renderer.flush(removingDisplayedImage: true)
    }
}
