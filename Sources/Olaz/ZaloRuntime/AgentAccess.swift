import AppKit
import Foundation
import Observation
import OlazCore

/// "Cho agent dùng Olaz" (Settings ▸ Agent, ADR-042): which chats AI agents may use over MCP, how much they may send, and
/// what they did. The agents themselves are answered in Rust (`olaz-agent`).
@MainActor @Observable
final class AgentAccess {
    struct Done: Equatable, Identifiable {
        let id: Int
        var at = Date.now
        let agent: String
        let chat: String?
        let what: String
    }

    /// Messages and reactions a minute; 0: agents only read.
    static let limits = [0, 5, 10, 20, 30]

    var isOn: Bool { didSet { defaults.set(isOn, forKey: OlazPrefs.agent) } }
    var perMinute: Int { didSet { defaults.set(perMinute, forKey: OlazPrefs.agentPerMinute) } }
    /// The agents connected now, by the number of their connection.
    private(set) var here: [UInt64: String] = [:]
    /// The last things agents did, newest first. Kept in memory only.
    private(set) var done: [Done] = []
    /// The chats picked, by account: another one that signs in here starts with none.
    private var picks: [String: Set<String>] = [:]

    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private var door: CoreAgents?
    @ObservationIgnored private var told: AgentAccessRecord?
    @ObservationIgnored private var count = 0

    init(defaults: UserDefaults) {
        self.defaults = defaults
        isOn = defaults.bool(forKey: OlazPrefs.agent)
        let kept = defaults.object(forKey: OlazPrefs.agentPerMinute) as? Int
        perMinute = kept.flatMap { Self.limits.contains($0) ? $0 : nil } ?? 5
    }

    /// Every place Olaz and SwiftZalo before it keep files in, there or not: messages, received photos, cookies, logs,
    /// preferences. Agents send nothing from them.
    static var ownFiles: [String] {
        let library = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask)[0]
        let ids = ["app.olaz.mac", "dev.swiftzalo.app"]
        let names = ["Olaz", "SwiftZalo"] + ids + ids.flatMap { [$0 + ".plist", $0 + ".binarycookies"] }
        let kept = ["Application Support", "Caches", "WebKit", "HTTPStorages", "Preferences"].flatMap { folder in
            names.map { library.appending(path: folder).appending(path: $0).path }
        }
        return kept + ["OlazNotifications", "olaz-drops"].map { FileManager.default.temporaryDirectory.appending(path: $0).path }
    }

    /// Copies a received file into the Downloads folder. A photo in JPEG XL becomes a JPEG: agents cannot open it.
    nonisolated static func keep(_ file: URL, name: String, photo: Bool, in folder: URL? = nil) -> URL? {
        let jpeg = FileManager.default.temporaryDirectory.appending(path: "olaz-agent-\(UUID().uuidString).jpg")
        defer { try? FileManager.default.removeItem(at: jpeg) }
        let converted = photo && CloudContainer(fileAt: file) == .jxl
            && CloudFiles.convertImage(at: file, to: .jpeg, destination: jpeg)
        return try? ChatFileResolver.saveToDownloads(staged: converted ? jpeg : file, displayName: name, downloadsDirectory: folder)
    }

    func picked(by account: String) -> Set<String> {
        picks[account] ?? Set(defaults.stringArray(forKey: OlazPrefs.agentChats + account) ?? [])
    }

    func pick(_ chats: Set<String>, for account: String) {
        picks[account] = chats
        defaults.set(chats.sorted(), forKey: OlazPrefs.agentChats + account)
    }

    /// Shut until the first `allow`.
    func open(_ door: CoreAgents?) {
        self.door = door
        told = nil
    }

    func allow(_ access: AgentAccessRecord?) {
        guard access != told else { return }
        told = access
        door?.allow(access: access)
    }

    /// Returns what to tell the user.
    func hear(_ news: AgentNewsRecord) -> String? {
        switch news {
        case .came(let guest, let name):
            here[guest] = name
            return "\(name) vừa kết nối vào \(AppBrand.name)"
        case .went(let guest):
            here[guest] = nil
        case .did(let guest, let agent, let chat, let what):
            // Newer agents say their name with each request, not when they connect.
            if here[guest] != nil { here[guest] = agent }
            // An agent that keeps asking the same fills one line.
            if let last = done.first, last.agent == agent, last.chat == chat, last.what == what { done.removeFirst() }
            count += 1
            done.insert(Done(id: count, agent: agent, chat: chat, what: what), at: 0)
            if done.count > 50 { done.removeLast() }
        case .failed(let text):
            return text
        }
        return nil
    }
}

/// Hands what the core says to the main actor, in order. Called from the core's own threads.
private final class AgentScreen: AgentScreenHost, @unchecked Sendable {
    private weak var engine: ZaloEngine?

    init(engine: ZaloEngine) { self.engine = engine }

    func agentNews(news: AgentNewsRecord) {
        // Not a `Task`: news must arrive in the order it was made.
        DispatchQueue.main.async { [weak engine = self.engine] in
            guard let engine else { return }
            MainActor.assumeIsolated {
                if let text = engine.agents.hear(news) { engine.conversationUI.show(.neutral, text) }
            }
        }
    }

    func agentPhoto(url: String, side: UInt32?) async -> Data? {
        guard let url = URL(string: url) else { return nil }
        guard let side else { return try? await MediaLoader.shared.data(for: url) }
        guard let photo = await MediaLoader.shared.image(for: url, maxPixelSize: CGFloat(side), cache: false),
              let image = photo.image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
        return GroupAvatarImage.jpeg(image, quality: 0.75)
    }

    func agentKeep(path: String, name: String, photo: Bool) async -> String? {
        AgentAccess.keep(URL(fileURLWithPath: path), name: name, photo: photo)?.path
    }

    func agentFile(chat: String, path: String) async -> ComposerOutcomeRecord {
        guard let engine else { return .failed(text: ComposerOutcome.genericFailure) }
        let file = URL(fileURLWithPath: path)
        let outcome = ChatDropLoader.isMediaURL(file)
            ? await engine.sendMedia([file], to: chat) : await engine.sendFiles([file], to: chat)
        switch outcome {
        case .done: return .done
        case .cancelled: return .cancelled
        case .failed(let text): return .failed(text: text)
        case .pending(let text): return .pending(text: text)
        }
    }
}

extension ZaloEngine {
    /// The picked chats that are not hidden; none until it is known which are.
    var agentChats: [ConversationSummary] {
        guard let me = profile?.userId, conversationActions.hiddenKnown else { return [] }
        let picked = agents.picked(by: me)
        return conversations.filter { picked.contains($0.id) && !conversationActions.isHidden($0.id) }
    }

    /// What agents may do now; nil while they are switched off.
    var agentAccess: AgentAccessRecord? {
        guard agents.isOn else { return nil }
        let me = phase == .ready && conversationActions.hiddenKnown ? profile?.userId : nil
        return AgentAccessRecord(store: me.map { storeURL(of: $0).path }, locked: appLock.isLocked,
                                 perMinute: UInt32(agents.perMinute), chats: me == nil ? [] : agentChats.map(\.coreRecord))
    }

    /// Once, when the core runs.
    func openToAgents(_ core: CoreEngine) {
        agents.open(try? CoreAgents(core: core, dir: dataDirectory.path, own: AgentAccess.ownFiles, screen: AgentScreen(engine: self)))
        shareAgentAccess()
    }

    /// Tells the core now and after each change of what `agentAccess` reads. While agents are off that is only the switch.
    private func shareAgentAccess() {
        withObservationTracking {
            agents.allow(agentAccess)
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in self?.shareAgentAccess() }
        }
    }
}

enum AgentPipe {
    /// The program an agent starts: this app's own binary.
    static var program: String { Bundle.main.executablePath ?? CommandLine.arguments[0] }

    /// How an agent is told to start it: `text` is copied, `note` says what to do with it where it is not a command.
    struct Setup {
        let agent: String, text: String
        var note: String?
    }

    static var setups: [Setup] {
        let run = "\"\(program)\""
        let path = program.replacing("\\", with: "\\\\").replacing("\"", with: "\\\"")
        return [
            Setup(agent: "Claude Code", text: "claude mcp add --scope user olaz -- \(run) --mcp"),
            Setup(agent: "Claude (ứng dụng)", text: """
            {
              "mcpServers": {
                "olaz": { "command": "\(path)", "args": ["--mcp"] }
              }
            }
            """, note: "Trong Claude, mở Settings ▸ Developer ▸ Edit Config, dán đoạn JSON vào tệp, lưu rồi mở lại Claude. Tệp đã có nội dung thì chỉ thêm phần còn thiếu."),
            Setup(agent: "Codex", text: "codex mcp add olaz -- \(run) --mcp"),
            Setup(agent: "Antigravity", text: "agy mcp add olaz -- \(run) --mcp"),
            Setup(agent: "Hermes Agent", text: "hermes mcp add olaz --command \(run) --args --mcp"),
        ]
    }

    /// `Olaz --mcp`: joins an agent to the running app. No window, no login and no data of its own.
    static func run() -> Never {
        guard let error = agentPipe(dir: ZaloPlatform.defaultUserData.path) else { exit(0) }
        FileHandle.standardError.write(Data("\(AppBrand.name) chưa mở, hoặc chưa bật Cài đặt ▸ Agent (\(error))\n".utf8))
        exit(1)
    }
}
