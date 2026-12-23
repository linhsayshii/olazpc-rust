import AppKit
import AVFoundation
import SwiftUI

/// The window of a call in Rust (`RustCalls`). Closing it hangs up.
@MainActor
final class CallWindow: NSObject, NSWindowDelegate {
    private static let voiceSize = NSSize(width: 340, height: 480)
    private static let videoSize = NSSize(width: 760, height: 560)

    private unowned let calls: RustCalls
    private(set) var window: NSWindow?
    private var callId: UInt32?
    private var showsVideo = false

    init(calls: RustCalls) { self.calls = calls }

    func show(_ call: RustCall) {
        // The window of the call before may still be there; it can have the wrong size and be behind others.
        if call.id != callId { close() }
        if window == nil { open(call) }
        guard let window else { return }
        window.title = call.name
        // A ringing call stays above other apps; a running one is a window like any other.
        window.level = call.stage == .incoming ? .floating : .normal
        if call.video, !showsVideo {
            showsVideo = true
            let old = window.frame
            let size = window.frameRect(forContentRect: NSRect(origin: .zero, size: Self.videoSize)).size
            let frame = NSRect(x: old.midX - size.width / 2, y: old.midY - size.height / 2, width: size.width, height: size.height)
            window.setFrame(window.constrainFrameRect(frame, to: window.screen), display: true, animate: true)
        }
    }

    func close() {
        window?.delegate = nil
        window?.close()
        window = nil
    }

    private func open(_ call: RustCall) {
        callId = call.id
        showsVideo = call.video
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: call.video ? Self.videoSize : Self.voiceSize),
                              styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = true
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = .black
        // Not quite opaque, or its shadow flickers over the glass sidebar behind it, frame by frame, while a picture moves.
        window.alphaValue = 0.999
        window.collectionBehavior = [.moveToActiveSpace, .fullScreenPrimary]
        window.contentView = NSHostingView(rootView: CallWindowView(calls: calls))
        window.delegate = self
        window.center()
        self.window = window
        if call.stage == .incoming {
            // Does not take the keyboard from what the user is typing.
            window.orderFrontRegardless()
        } else {
            window.makeKeyAndOrderFront(nil)
        }
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        // The window goes when the call has ended.
        calls.hangUp()
        return calls.current == nil
    }
}

struct CallWindowView: View {
    let calls: RustCalls

    var body: some View {
        if let call = calls.current {
            ZStack {
                LinearGradient(colors: [Color(red: 0.09, green: 0.16, blue: 0.29), Color(red: 0.03, green: 0.05, blue: 0.1)],
                               startPoint: .top, endPoint: .bottom)
                if call.showsPeerPicture {
                    LayerView(layer: calls.peerLayer).background(.black)
                } else {
                    person(call)
                }
                VStack(spacing: 0) {
                    if call.showsPeerPicture { caption(call) }
                    Spacer()
                    CallControls(calls: calls, call: call)
                        .padding(.bottom, 28)
                }
                if call.cameraOn {
                    CameraPreview(session: calls.cameraSession)
                        .frame(width: 160, height: 120)
                        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                        .shadow(radius: 6)
                        // Below the caption.
                        .padding(.top, 72)
                        .padding(.trailing, 16)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                        .accessibilityLabel("Camera của bạn")
                }
            }
            // The window's smallest size, 300 × 400 with the title bar. The hosting view overwrites `contentMinSize`.
            .frame(minWidth: 300, minHeight: 368)
            .ignoresSafeArea()
            .foregroundStyle(.white)
            .environment(\.locale, Locale(identifier: "vi_VN"))
        }
    }

    private func person(_ call: RustCall) -> some View {
        VStack(spacing: 10) {
            RemoteAvatar(url: call.avatar, name: call.name, size: 112)
                .padding(.bottom, 8)
            Text(call.name)
                .font(.system(size: 22, weight: .semibold))
                .lineLimit(2)
                .multilineTextAlignment(.center)
            CallStatusLine(call: call)
                .font(.system(size: 14))
                .foregroundStyle(.white.opacity(0.7))
        }
        .padding(.horizontal, 24)
        .padding(.bottom, 90)
    }

    private func caption(_ call: RustCall) -> some View {
        HStack(spacing: 8) {
            Text(call.name).fontWeight(.semibold).lineLimit(1)
            // A long name gives way, not the time.
            CallStatusLine(call: call).fixedSize().foregroundStyle(.white.opacity(0.8))
        }
        .font(.system(size: 13))
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.black.opacity(0.45), in: Capsule())
        // Below the window's buttons, which a long name would reach in a narrow window.
        .padding(.top, 36)
    }
}

extension RustCall {
    var showsPeerPicture: Bool { stage == .talking && peerCameraOn }
}

/// What the call is doing, or how long it has run.
private struct CallStatusLine: View {
    let call: RustCall

    var body: some View {
        HStack(spacing: 6) {
            if call.stage == .talking, let since = call.connectedAt {
                Text(since, style: .timer).monospacedDigit()
                if call.peerMuted {
                    Label("Đã tắt micro", systemImage: "mic.slash.fill")
                }
            } else {
                Text(call.status)
            }
        }
    }
}

private struct CallControls: View {
    let calls: RustCalls
    let call: RustCall

    var body: some View {
        HStack(spacing: 22) {
            switch call.stage {
            case .incoming:
                button("Từ chối", symbol: "phone.down.fill", color: .red, action: calls.hangUp)
                    .keyboardShortcut(.cancelAction)
                button("Trả lời", symbol: call.video ? "video.fill" : "phone.fill", color: .green, action: calls.answer)
                    .keyboardShortcut(.defaultAction)
            case .calling, .ringing, .connecting:
                button("Kết thúc", symbol: "phone.down.fill", color: .red, action: calls.hangUp)
            case .talking:
                HStack(spacing: 2) {
                    button(call.isMuted ? "Bật micro" : "Tắt micro", symbol: call.isMuted ? "mic.slash.fill" : "mic.fill",
                           isOff: call.isMuted, action: calls.toggleMute)
                    CallDeviceMenu(title: "Chọn micro và loa", kinds: [.microphone, .speaker], calls: calls)
                }
                // Phones refuse to turn a voice call with a computer into a video call; Zalo PC locks its button too.
                HStack(spacing: 2) {
                    button(!call.video ? "Camera chỉ dành cho cuộc gọi video" : call.cameraOn ? "Tắt camera" : "Bật camera",
                           symbol: call.cameraOn ? "video.fill" : "video.slash.fill",
                           isOff: call.video && !call.cameraOn) { calls.setCamera(!call.cameraOn) }
                        .disabled(!call.video)
                        .opacity(call.video ? 1 : 0.5)
                    if call.video { CallDeviceMenu(title: "Chọn camera", kinds: [.camera], calls: calls) }
                }
                button("Kết thúc", symbol: "phone.down.fill", color: .red, action: calls.hangUp)
            case .ended:
                EmptyView()
            }
        }
    }

    /// Grey over the peer's picture: it must stand out from a bright picture and from the black beside it.
    private var plain: Color { call.showsPeerPicture ? Color(white: 0.25).opacity(0.85) : .white.opacity(0.18) }

    private func button(_ title: String, symbol: String, color: Color? = nil, isOff: Bool = false,
                        action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 20, weight: .medium))
                .foregroundStyle(isOff ? .black : .white)
                .frame(width: 54, height: 54)
                .background(isOff ? .white : color ?? plain, in: Circle())
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .help(title)
        .accessibilityLabel(title)
    }
}

/// The arrow beside a button that opens the list of devices.
private struct CallDeviceMenu: View {
    let title: String
    let kinds: [CallDevice.Kind]
    let calls: RustCalls

    var body: some View {
        Menu {
            ForEach(kinds, id: \.self) { kind in
                Picker(kind.name, selection: choice(kind)) {
                    Text("Theo hệ thống").tag(String?.none)
                    ForEach(calls.devices[kind] ?? [], id: \.self) { Text($0.name).tag(String?.some($0.id)) }
                }
                .pickerStyle(.inline)
            }
        } label: {
            Image(systemName: "chevron.down")
                .font(.system(size: 11, weight: .bold))
                .foregroundStyle(.white)
                .shadow(color: .black.opacity(0.6), radius: 2)
                .frame(width: 22, height: 54)
                .contentShape(Rectangle())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(title)
        .accessibilityLabel(title)
        .task { await calls.findDevices() }
        // Something may have been plugged in since.
        .onHover { if $0 { Task { await calls.findDevices() } } }
    }

    /// While the chosen device is away the system's stands in, and is what the menu ticks.
    private func choice(_ kind: CallDevice.Kind) -> Binding<String?> {
        Binding {
            let id = calls.chosen[kind]
            return calls.devices[kind]?.contains { $0.id == id } == true ? id : nil
        } set: { calls.choose(kind, $0) }
    }
}

private extension CallDevice.Kind {
    var name: String {
        switch self {
        case .microphone: "Micro"
        case .speaker: "Loa"
        case .camera: "Camera"
        }
    }
}

/// Shows a layer somebody else draws into.
private struct LayerView: NSViewRepresentable {
    let layer: CALayer

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        view.layer = layer
        view.wantsLayer = true
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {}
}

/// Our own camera, mirrored.
private struct CameraPreview: NSViewRepresentable {
    let session: AVCaptureSession

    final class PreviewView: NSView {
        let preview: AVCaptureVideoPreviewLayer

        init(session: AVCaptureSession) {
            preview = AVCaptureVideoPreviewLayer(session: session)
            super.init(frame: .zero)
            wantsLayer = true
            preview.videoGravity = .resizeAspectFill
            preview.setAffineTransform(CGAffineTransform(scaleX: -1, y: 1))
            layer?.addSublayer(preview)
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

        override func layout() {
            super.layout()
            preview.frame = bounds
        }
    }

    func makeNSView(context: Context) -> PreviewView { PreviewView(session: session) }
    func updateNSView(_ view: PreviewView, context: Context) {}
}
