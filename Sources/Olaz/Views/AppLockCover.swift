import AppKit
import SwiftUI

/// Puts the lock screen over the whole window, toolbar included, while the app is locked.
struct AppLockPresenter: NSViewRepresentable {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell

    func makeNSView(context: Context) -> AppLockAnchor { AppLockAnchor(engine: engine, shell: shell) }
    func updateNSView(_ view: AppLockAnchor, context: Context) {}
}

/// Invisible view in the window's content that owns the cover. It follows the lock itself: SwiftUI may not update views that
/// are hidden, and these are while the app is locked.
final class AppLockAnchor: NSView {
    private let engine: ZaloEngine
    private let shell: ShellModel
    private(set) var cover: AppLockCover?

    init(engine: ZaloEngine, shell: ShellModel) {
        self.engine = engine
        self.shell = shell
        super.init(frame: .zero)
        follow()
        NotificationCenter.default.addObserver(self, selector: #selector(didLock), name: AppLock.didLock, object: nil)
    }

    required init?(coder: NSCoder) { nil }

    private var showsLock: Bool { engine.appLock.isLocked && (engine.phase == .ready || engine.phase == .signingIn) }

    private func follow() {
        withObservationTracking { _ = showsLock } onChange: { [weak self] in
            Task { @MainActor in
                self?.refresh(fading: true)
                self?.follow()
            }
        }
    }

    /// Before the chat closes and SwiftUI redraws the shell: the fade is under way by then and hides that work.
    @objc private func didLock() { refresh(fading: true) }

    /// A window that opens while the app is locked is covered at once.
    override func viewDidMoveToWindow() { refresh(fading: false) }

    private func refresh(fading: Bool) {
        let keepsShell = engine.appLock.keepsShell
        guard showsLock, let window else {
            // A shell that is only being built now needs a moment before it can be shown.
            cover?.leave(after: keepsShell ? 0 : 0.1)
            cover = nil
            return
        }
        guard cover == nil else { return }
        var frameView: NSView = self
        while let next = frameView.superview { frameView = next }
        let screen = AppLockScreen().modifier(IncomingCallOverlay()).olazAppearance(engine: engine, shell: shell)
        let cover = AppLockCover(over: frameView, window: window, lock: engine.appLock, content: AnyView(screen))
        self.cover = cover
        cover.enter(fading: fading && keepsShell)
    }
}

/// The lock screen as the topmost view of the window. Once it is opaque every other view of the window is hidden for AppKit
/// too: no clicks, keys, tooltips or accessibility reach them, and they are back at once when the code is right.
/// It fades with Core Animation, which goes on while the main thread is busy.
final class AppLockCover: NSView {
    private static let fade = 0.18

    private var hiddenViews: [NSView] = []
    private weak var previousFocus: NSResponder?
    private var isLeaving = false
    private let lock: AppLock

    init(over frameView: NSView, window: NSWindow, lock: AppLock, content: AnyView) {
        self.lock = lock
        super.init(frame: frameView.bounds)
        autoresizingMask = [.width, .height]
        wantsLayer = true
        let host = NSHostingView(rootView: content)
        host.sizingOptions = []
        host.frame = bounds
        host.autoresizingMask = [.width, .height]
        addSubview(host)
        // The window's own title bar is under the cover.
        let bar = TitleBar(frame: NSRect(x: 0, y: bounds.height - 40, width: bounds.width, height: 40))
        bar.autoresizingMask = [.width, .minYMargin]
        addSubview(bar)
        for type in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
            guard let original = window.standardWindowButton(type), !original.isHidden,
                  let button = NSWindow.standardWindowButton(type, for: window.styleMask) else { continue }
            button.frame = original.convert(original.bounds, to: frameView)
            button.autoresizingMask = [.maxXMargin, .minYMargin]
            addSubview(button)
        }
        // The text field's editor stands in for the field itself.
        let focus = window.firstResponder
        previousFocus = (focus as? NSTextView).flatMap { $0.isFieldEditor ? $0.delegate as? NSResponder : $0 } ?? focus
        for name in [NSWindow.willBeginSheetNotification, NSWindow.willEnterFullScreenNotification] {
            NotificationCenter.default.addObserver(self, selector: #selector(otherWindowOpens), name: name, object: window)
        }
        // Only the frame view holds the toolbar too. AppKit logs one "unknown subview" warning for it.
        frameView.addSubview(self)
        // macOS 26 adds some of its own views only once the window shows: at launch, after the cover.
        layer?.zPosition = 1000
    }

    required init?(coder: NSCoder) { nil }

    /// The cover does not reach a sheet nor the toolbar of a full screen window.
    @objc private func otherWindowOpens() { lock.dropShell() }

    func enter(fading: Bool) {
        guard fading else { hideOthers(); return }
        layoutSubtreeIfNeeded()
        animate(from: 0, to: 1)
        displayIfNeeded()
        CATransaction.flush()
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.fade + 0.05) { [weak self] in self?.hideOthers() }
    }

    func leave(after delay: Double) {
        guard !isLeaving else { return }
        isLeaving = true
        NotificationCenter.default.removeObserver(self)
        for view in hiddenViews { view.isHidden = false }
        if let view = previousFocus as? NSView, view.window === window { window?.makeFirstResponder(view) }
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [self] in
            animate(from: 1, to: 0)
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.fade) { self.removeFromSuperview() }
        }
    }

    private func hideOthers() {
        guard !isLeaving, let superview else { return }
        hiddenViews = superview.subviews.filter { $0 !== self && !$0.isHidden }
        for view in hiddenViews { view.isHidden = true }
    }

    private func animate(from: Double, to: Double) {
        let animation = CABasicAnimation(keyPath: "opacity")
        animation.fromValue = from
        animation.toValue = to
        animation.duration = Self.fade
        layer?.add(animation, forKey: "fade")
        alphaValue = to
    }

    /// While it fades out the shell already takes the clicks.
    override func hitTest(_ point: NSPoint) -> NSView? { isLeaving ? nil : super.hitTest(point) }

    private final class TitleBar: NSView {
        override func mouseDown(with event: NSEvent) { window?.performDrag(with: event) }
    }
}
