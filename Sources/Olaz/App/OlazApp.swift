import AppKit
import SwiftUI

@MainActor
final class OlazAppDelegate: NSObject, NSApplicationDelegate {
    var openMainWindow: (() -> Void)?
    var onLaunch: (() -> Void)?
    var onTerminate: (() -> Void)?

    func applicationWillFinishLaunching(_ notification: Notification) {
        UserDefaults.standard.set(false, forKey: "NSQuitAlwaysKeepsWindows")
        // The chosen mode before the first window draws (the window root applies it again and on every change).
        let mode = UserDefaults.standard.string(forKey: Appearance.storageKey).flatMap(Appearance.init(rawValue:)) ?? .system
        NSApp.appearance = mode.nsAppearance
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSWindow.allowsAutomaticWindowTabbing = false
        NSApp.setActivationPolicy(.regular)
        MediaLoader.trackDisplayColorSpace()
        onLaunch?()
        DispatchQueue.main.async { [weak self] in
            if NSApp.windows.filter({ $0.canBecomeMain && $0.isVisible }).isEmpty {
                self?.openMainWindow?()
            }
            NSApp.activate()
        }
    }

    /// Soft close: Cmd+W (or the red button) only closes the window. The engine, WebSocket and notifications keep
    /// running, like the official Zalo PC; Cmd+Q quits. The Dock icon or a notification brings the window back.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationWillTerminate(_ notification: Notification) {
        onTerminate?()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            openMainWindow?()
        }
        NSApp.activate()
        return true
    }
}

struct OlazApp: App {
    @NSApplicationDelegateAdaptor(OlazAppDelegate.self) private var appDelegate
    @Environment(\.openWindow) private var openWindow
    @State private var engine = ZaloEngine()
    @State private var shell = ShellModel()
    @AppStorage(OlazPrefs.setupPending) private var setupPending = false

    var body: some Scene {
        let _ = {
            let open = openWindow
            let eng = engine
            appDelegate.openMainWindow = { open(id: "main") }
            NativeNotifier.shared.openMainWindow = { open(id: "main") }
            appDelegate.onLaunch = {
                eng.start()
                eng.reconnectOnWakeAndNetworkReturn()
            }
            appDelegate.onTerminate = { eng.stopCallHelper() }
        }()
        Window(AppBrand.name, id: "main") {
            RootView()
                .olazAppearance(engine: engine, shell: shell)
                .modifier(ShellMinimumSize(shell: shell))
                .task {
                    engine.start()
                    engine.scheduleRuntimeUpgradeCheck()
                    await EngineProbe.runUISmokeIfRequested(engine: engine, shell: shell)
                    await PerfProbe.runIfRequested(engine: engine, shell: shell)
                }
        }
        .defaultLaunchBehavior(.presented)
        .restorationBehavior(.disabled)
        .windowToolbarStyle(.unified)
        .windowResizability(.contentMinSize)
        .commands {
            OlazCommands(engine: engine, shell: shell)
            CommandGroup(before: .windowList) {
                Button("Cửa sổ chính") { openWindow(id: "main") }
                    .keyboardShortcut("0", modifiers: .command)
                Divider()
            }
            CommandMenu("Tài khoản") {
                Button("Lấy mã QR mới") { engine.refreshQR() }
                    .keyboardShortcut("R", modifiers: [.command, .shift])
                    .disabled(!engine.phase.isLogin)
                Button("Khóa màn hình") {
                    if engine.appLock.hasCode {
                        // Without a window on screen nothing would take the shell down again.
                        engine.lockApp(coveringShell: shell.window?.isVisible == true)
                    } else {
                        openWindow(id: "main")
                        shell.showAppLockSetup = true
                    }
                }
                .keyboardShortcut("l", modifiers: .command)
                .disabled(engine.phase != .ready || setupPending || engine.appLock.isLocked)
                // No shortcut: ⇧⌘L signed out at once, one key away from ⌘L.
                Button("Đăng xuất") { engine.logOut() }
                    .disabled(engine.profile == nil)
            }
        }

        Settings {
            SettingsView()
                .olazAppearance(engine: engine, shell: shell)
        }
    }
}

// MARK: - Appearance

/// Applies what Settings ▸ Giao diện picks (mode, accent, message text size, Dock icon) plus the shared environment, so the
/// main window and the Settings window always look the same and react live.
private struct OlazAppearance: ViewModifier {
    let engine: ZaloEngine
    let shell: ShellModel
    @AppStorage(Appearance.storageKey) private var appearance = Appearance.system
    @AppStorage(OlazPrefs.accent) private var accent = OlazAccent.blue
    @AppStorage(OlazPrefs.textSize) private var textSize = OlazTextSize.standard
    @AppStorage(OlazPrefs.appIcon) private var appIcon = OlazAppIcon.c

    func body(content: Content) -> some View {
        content
            .environment(engine)
            .environment(shell)
            .environment(\.locale, Locale(identifier: "vi_VN"))
            .environment(\.olazTextScale, textSize.scale)
            .tint(accent.color)
            // The mode goes to AppKit (`NSApp.appearance`), not `.preferredColorScheme`: going from Sáng/Tối back to "Theo
            // hệ thống" through `preferredColorScheme(nil)` left SwiftUI on the old scheme while the windows followed macOS,
            // so text kept the old color over the new background. Every window, AppKit's own included, follows this.
            .onChange(of: appearance, initial: true) { _, mode in NSApplication.shared.appearance = mode.nsAppearance }
            // `initial` restores the chosen Dock icon on launch; the Settings window repeats it harmlessly.
            .onChange(of: appIcon, initial: true) { _, icon in icon.applyToDock() }
    }
}

extension View {
    /// Root styling and environment shared by every window of the app (see `OlazAppearance`).
    func olazAppearance(engine: ZaloEngine, shell: ShellModel) -> some View {
        modifier(OlazAppearance(engine: engine, shell: shell))
    }
}

/// While the inspector shows, the window may not get narrower than what keeps the chat usable beside it. Read in a modifier of
/// its own, not in `OlazApp.body`: there every inspector toggle re-ran the scene and re-placed the whole window and its toolbar.
private struct ShellMinimumSize: ViewModifier {
    let shell: ShellModel

    func body(content: Content) -> some View {
        content.frame(minWidth: shell.holdsInspectorRoom ? InspectorRoom.windowMinWidthWithInspector : InspectorRoom.windowMinWidth,
                      minHeight: 620)
    }
}

extension OlazAppIcon {
    /// Shows this icon in the Dock. The primary icon (`c`) is the bundle's own, restored by clearing the override; outside a
    /// bundle (`swift run`) there is none to restore, so the image is set instead. The override lasts until the app quits.
    @MainActor func applyToDock() {
        let isBundled = Bundle.main.bundleURL.pathExtension == "app"
        NSApp.applicationIconImage = self == .c && isBundled ? nil : image
    }
}

enum Appearance: String, CaseIterable, Identifiable {
    case system, light, dark
    /// The `UserDefaults` key of the mode picked in Settings ▸ Giao diện.
    static let storageKey = "olaz.appearance"
    var id: String { rawValue }
    var title: String {
        switch self {
        case .system: "Theo hệ thống"
        case .light: "Sáng"
        case .dark: "Tối"
        }
    }
    /// The app-wide AppKit appearance for this mode; nil follows macOS.
    var nsAppearance: NSAppearance? {
        switch self {
        case .system: nil
        case .light: NSAppearance(named: .aqua)
        case .dark: NSAppearance(named: .darkAqua)
        }
    }
}
