import Foundation
import OlazCore
import Testing
@testable import Olaz

/// What Settings ▸ Agent lets through to `olaz-agent`, whose own tests cover what agents can do with it.
@MainActor @Suite struct AgentAccessTests {
    private let suite = "olaz.tests.agent.\(UUID().uuidString)"
    private var defaults: UserDefaults { UserDefaults(suiteName: suite)! }

    private func done() { defaults.removePersistentDomain(forName: suite) }

    private func signIn(_ engine: ZaloEngine, _ uid: String = "me") {
        engine.applySessionMirror(phase: .ready, profile: .init(userId: uid, displayName: "Tôi", avatar: nil, phone: nil),
                                  signOutNotice: nil, selfConversationId: nil, clientVersion: nil)
    }

    private func chat(_ id: String) -> ZaloEngine.ConversationSummary {
        .init(id: id, isGroup: false, name: "Bạn \(id)", avatar: nil, pinned: false, members: 0, unread: 0, preview: nil)
    }

    @Test func agentsGetOnlyThePickedChatsOfThisAccount() throws {
        defer { done() }
        let engine = ZaloEngine.isolated(userDefaultsSuiteName: suite)
        #expect(engine.agentAccess == nil, "off until the user switches it on")
        engine.agents.isOn = true
        engine.conversations = [chat("1"), chat("2"), chat("3")]
        engine.agents.pick(["1", "2"], for: "me")
        #expect(engine.agentAccess?.store == nil && engine.agentAccess?.chats.isEmpty == true, "not signed in")

        signIn(engine)
        #expect(engine.agentAccess?.store == nil && engine.agentAccess?.chats.isEmpty == true, "hidden chats not known yet")
        engine.conversationActions.hiddenKnown = true
        engine.conversationActions.hiddenIds = ["2"]
        let access = try #require(engine.agentAccess)
        #expect(access.chats.map(\.id) == ["1"] && access.perMinute == 5 && !access.locked)
        #expect(access.store == engine.storeURL(of: "me").path)

        try engine.appLock.setCode("1234", uid: "me")
        engine.lockApp()
        #expect(engine.agentAccess?.locked == true)

        signIn(engine, "other")
        #expect(engine.agentAccess?.chats.isEmpty == true, "another account starts with none")
    }

    /// `olaz-agent` refuses what is in these; its own tests cover how.
    @Test func everyPlaceOlazKeepsFilesInIsNamed() {
        let own = AgentAccess.ownFiles
        let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
        let kept = [ZaloPlatform.defaultUserData, ZaloRuntime.root, caches.appending(path: "Olaz/files"),
                    ZaloPlatform.defaultUserData.deletingLastPathComponent().appending(path: "logs"),
                    ChatDropLoader.defaultStagingRoot]
        for place in kept.map(\.path) + MediaLoader.legacyLocalRoots {
            #expect(own.contains { place == $0 || place.hasPrefix($0 + "/") }, "\(place)")
        }
    }

    @Test func aPhotoAgentsDownloadIsOneTheyCanOpen() throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: "agent-keep-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        // The sample of jxl-oxide's documentation.
        let photo = try #require(Data(base64Encoded: "/wowVBAJCAYBAHgASzhBPLY6Uf4ARx6ghbgnGkhFhBtxT6g+jjADkoQB"))
        let file = dir.appending(path: "a.jxl")
        try photo.write(to: file)
        let kept = try #require(AgentAccess.keep(file, name: "Zalo_1", photo: true, in: dir))
        #expect(kept.lastPathComponent == "Zalo_1.jpg" && CloudContainer(fileAt: kept) == .jpeg)
        let sent = try #require(AgentAccess.keep(file, name: "b.jxl", photo: false, in: dir))
        #expect(try Data(contentsOf: sent) == photo, "a file stays as it was sent")
    }

    @Test func theChoicesSurviveARelaunch() {
        defer { done() }
        let first = AgentAccess(defaults: defaults)
        first.isOn = true
        first.perMinute = 0
        first.pick(["7"], for: "me")
        let second = AgentAccess(defaults: defaults)
        #expect(second.isOn && second.perMinute == 0 && second.picked(by: "me") == ["7"] && second.picked(by: "other").isEmpty)
        defaults.set(1000, forKey: OlazPrefs.agentPerMinute)
        #expect(AgentAccess(defaults: defaults).perMinute == 5, "not one of the choices")
    }

    @Test func listsWhatAgentsDid() {
        defer { done() }
        let agents = AgentAccess(defaults: defaults)
        #expect(agents.hear(.came(guest: 1, name: "rmcp")) == "rmcp vừa kết nối vào Olaz")
        for _ in 0..<3 { _ = agents.hear(.did(guest: 1, agent: "Claude Code", chat: "2", what: "Đọc tin nhắn")) }
        #expect(agents.done.count == 1 && agents.here == [1: "Claude Code"])
        for i in 0..<60 { _ = agents.hear(.did(guest: 1, agent: "Claude Code", chat: "2", what: "Gửi “\(i)”")) }
        #expect(agents.done.count == 50 && agents.done.first?.what == "Gửi “59”")
        _ = agents.hear(.went(guest: 1))
        #expect(agents.here.isEmpty)
    }

    /// The core opens its socket with the switch and shuts it again.
    @Test func theSwitchOpensAndShutsTheDoor() async throws {
        defer { done() }
        // Short: the path of a socket holds 103 bytes.
        let dir = URL(fileURLWithPath: "/tmp/olaz-\(UUID().uuidString.prefix(8))", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = ZaloEngine(dataDirectory: dir, useKeychain: false, userDefaultsSuiteName: suite)
        _ = try #require(await engine.ensureCoreEngine())
        defer { engine.stopCoreEngine() }
        let socket = dir.appendingPathComponent("agent.sock").path
        #expect(!FileManager.default.fileExists(atPath: socket))
        for on in [true, false] {
            engine.agents.isOn = on
            #expect(await pollUntil { FileManager.default.fileExists(atPath: socket) == on })
        }
    }

    @Test func claudeAppGetsReadableJSON() throws {
        let text = try #require(AgentPipe.setups.first { $0.note != nil }?.text)
        let config = try #require(try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: [String: [String: Any]]])
        #expect(config["mcpServers"]?["olaz"]?["command"] as? String == AgentPipe.program)
        #expect(config["mcpServers"]?["olaz"]?["args"] as? [String] == ["--mcp"])
    }
}
