import AppKit
import SwiftUI

/// Reports whether the window of its (invisible) view is in use: Olaz is the active app and the window can be seen.
///
/// `scenePhase` does not tell: on macOS it stays `.active` while another app is in front, the window is on another Space
/// or covered, or the screen is locked.
struct WindowInUseReader: NSViewRepresentable {
    let onChange: @MainActor (Bool) -> Void

    static func isInUse(_ window: NSWindow) -> Bool {
        NSApp?.isActive == true && window.occlusionState.contains(.visible)
    }

    final class Reader: NSView {
        var onChange: (@MainActor (Bool) -> Void)?
        private let isInUse: @MainActor (NSWindow) -> Bool
        private var reported: Bool?

        init(isInUse: @escaping @MainActor (NSWindow) -> Bool = WindowInUseReader.isInUse) {
            self.isInUse = isInUse
            super.init(frame: .zero)
        }

        required init?(coder: NSCoder) { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            let center = NotificationCenter.default
            center.removeObserver(self)
            if let window {
                center.addObserver(self, selector: #selector(refresh), name: NSWindow.didChangeOcclusionStateNotification, object: window)
                center.addObserver(self, selector: #selector(refresh), name: NSApplication.didBecomeActiveNotification, object: nil)
                center.addObserver(self, selector: #selector(refresh), name: NSApplication.didResignActiveNotification, object: nil)
            }
            // SwiftUI may be in the middle of an update here.
            Task { [weak self] in self?.refresh() }
        }

        @objc private func refresh() {
            let now = window.map(isInUse) ?? false
            guard now != reported else { return }
            reported = now
            onChange?(now)
        }
    }

    func makeNSView(context: Context) -> Reader {
        let view = Reader()
        view.onChange = onChange
        return view
    }

    func updateNSView(_ view: Reader, context: Context) { view.onChange = onChange }
}
