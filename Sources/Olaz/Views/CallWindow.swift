import AppKit
import AVFoundation
import OlazCore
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
        if call.needsRoom, !showsVideo {
            showsVideo = true
            let old = window.frame
            let size = window.frameRect(forContentRect: NSRect(origin: .zero, size: Self.videoSize)).size
            let frame = NSRect(x: old.midX - size.width / 2, y: old.midY - size.height / 2, width: size.width, height: size.height)
            window.setFrame(window.constrainFrameRect(frame, to: window.screen), display: true, animate: true)
        }
    }

    func close() {
        if let sheet = window?.attachedSheet { window?.endSheet(sheet) }
        window?.delegate = nil
        window?.close()
        window = nil
    }

    private func open(_ call: RustCall) {
        callId = call.id
        showsVideo = call.needsRoom
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: call.needsRoom ? Self.videoSize : Self.voiceSize),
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
        window.contentView = NSHostingView(rootView: CallWindowView(calls: calls).environment(calls.engine))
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
                } else if call.showsMembers {
                    CallTiles(calls: calls, call: call)
                } else {
                    person(call)
                }
                VStack(spacing: 0) {
                    if call.showsPeerPicture || call.showsMembers { caption(call) }
                    Spacer()
                    if call.stage == .talking, call.noMicrophone {
                        Label("Không có micro, bạn chỉ nghe được", systemImage: "mic.slash.fill")
                            .font(.system(size: 13))
                            .shadow(radius: 3)
                            .padding(.bottom, 14)
                    }
                    CallControls(calls: calls, call: call)
                        .padding(.bottom, 28)
                }
                if call.cameraOn, !call.isGroup {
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
            // A group call has one more button.
            .frame(minWidth: call.isGroup ? 360 : 300, minHeight: 368)
            .ignoresSafeArea()
            .foregroundStyle(.white)
            .sheet(item: Binding(get: { calls.picker }, set: { _ in })) { GroupCallPickerSheet(picker: $0) }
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
        .padding(.horizontal, 12)
        // Below the window's buttons, which a long name would reach in a narrow window.
        .padding(.top, 36)
    }
}

extension RustCall {
    var showsPeerPicture: Bool { !isGroup && stage == .talking && peerCameraOn }
    /// A tile for each member instead of one person.
    var showsMembers: Bool { isGroup && ![.incoming, .ended].contains(stage) && !members.isEmpty }
    var needsRoom: Bool { video || isGroup }
}

/// Everybody in a group call, with a camera's picture or the avatar.
private struct CallTiles: View {
    let calls: RustCalls
    let call: RustCall

    var body: some View {
        TileLayout {
            // Until the server names them, all have the id 0.
            ForEach(call.members, id: \.tileId) { tile($0) }
        }
        .padding(.horizontal, 12)
        // Below the caption, above the buttons.
        .padding(.top, 72)
        .padding(.bottom, 94)
    }

    private func tile(_ member: CallMemberRecord) -> some View {
        ZStack {
            Color.white.opacity(0.1)
            if member.own, call.cameraOn {
                CameraPreview(session: calls.cameraSession)
            } else if !member.own, member.camera, let layer = calls.layer(of: member.id) {
                LayerView(layer: layer)
            } else {
                GeometryReader { tile in
                    // Above the name, which takes the lowest 34 points.
                    let size = max(24, min(64, tile.size.width - 12, tile.size.height - 42))
                    RemoteAvatar(url: member.avatar.isEmpty ? nil : URL(string: member.avatar), name: member.shownName, size: size)
                        .position(x: tile.size.width / 2, y: min(tile.size.height / 2, tile.size.height - 34 - size / 2))
                }
            }
        }
        .overlay(alignment: .bottomLeading) {
            HStack(spacing: 5) {
                if member.muted { Image(systemName: "mic.slash.fill").accessibilityLabel("Đã tắt micro") }
                if member.ringing {
                    // In a small tile a sign stands for the words.
                    ViewThatFits(in: .horizontal) {
                        HStack(spacing: 5) {
                            Text(member.shownName)
                            Text("Đang đổ chuông…").foregroundStyle(.white.opacity(0.8))
                        }
                        HStack(spacing: 5) {
                            Image(systemName: "phone.connection.fill").accessibilityLabel("Đang đổ chuông…")
                            Text(member.shownName)
                        }
                    }
                } else {
                    Text(member.own ? "Bạn" : member.shownName)
                }
            }
            .font(.system(size: 12, weight: .medium))
            .lineLimit(1)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(.black.opacity(0.45), in: Capsule())
            .padding(8)
        }
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay {
            if call.speaking.contains(member.id) {
                RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(.green, lineWidth: 3)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

private extension CallMemberRecord {
    var tileId: String { id == 0 ? "?\(userId)" : "\(id)" }
    var shownName: String { name.isEmpty ? "Người dùng Zalo" : name }
}

/// Tiles of one size that fill the space, the last row in the middle.
struct TileLayout: Layout {
    private static let gap: CGFloat = 8

    static func frames(_ count: Int, in bounds: CGRect) -> [CGRect] {
        guard count > 0 else { return [] }
        let longer = Int(Double(count).squareRoot().rounded(.up)), shorter = (count + longer - 1) / longer
        // Pictures are 4:3, so two in a narrow window stand one above the other, not as two strips.
        let (columns, rows) = bounds.height > bounds.width * 0.75 ? (shorter, longer) : (longer, shorter)
        let width = max(0, (bounds.width - gap * CGFloat(columns - 1)) / CGFloat(columns))
        let height = max(0, (bounds.height - gap * CGFloat(rows - 1)) / CGFloat(rows))
        return (0..<count).map { index in
            let (row, column) = index.quotientAndRemainder(dividingBy: columns)
            let missing = row == rows - 1 ? rows * columns - count : 0
            return CGRect(x: bounds.minX + (CGFloat(column) + CGFloat(missing) / 2) * (width + gap),
                          y: bounds.minY + CGFloat(row) * (height + gap), width: width, height: height)
        }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions()
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (view, frame) in zip(subviews, Self.frames(subviews.count, in: bounds)) {
            view.place(at: frame.origin, proposal: ProposedViewSize(frame.size))
        }
    }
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
                    CallDeviceMenu(title: "Chọn micro và loa", kinds: [.microphone, .speaker], calls: calls, overPicture: call.showsPeerPicture)
                }
                // Phones refuse to turn a voice call with a computer into a video call; Zalo PC locks its button too.
                HStack(spacing: 2) {
                    button(!call.video ? "Camera chỉ dành cho cuộc gọi video" : call.cameraOn ? "Tắt camera" : "Bật camera",
                           symbol: call.cameraOn ? "video.fill" : "video.slash.fill",
                           isOff: call.video && !call.cameraOn) { calls.setCamera(!call.cameraOn) }
                        .disabled(!call.video && !calls.triesVideo)
                        .opacity(call.video || calls.triesVideo ? 1 : 0.5)
                    if call.video { CallDeviceMenu(title: "Chọn camera", kinds: [.camera], calls: calls, overPicture: call.showsPeerPicture) }
                }
                if call.isGroup {
                    button("Thêm người vào cuộc gọi", symbol: "person.badge.plus", action: calls.pickMorePeople)
                        .disabled(!calls.canAddPeople)
                        .opacity(calls.canAddPeople ? 1 : 0.5)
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
    let overPicture: Bool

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
                .frame(width: 22, height: 22)
                // A white arrow alone is lost on a bright picture.
                .background(overPicture ? Color(white: 0.25).opacity(0.85) : .clear, in: Circle())
                .frame(height: 54)
                .contentShape(Rectangle())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .help(title)
        .accessibilityLabel(title)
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
