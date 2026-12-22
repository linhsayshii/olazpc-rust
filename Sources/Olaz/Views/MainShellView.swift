import AppKit
import SwiftUI

/// Signed-in window: Mail / Messages-style three columns. The sidebar picks a destination (mailboxes, Cloud, zCloud,
/// Danh bạ), the content column lists it (the inbox list also filters by label) and the detail column shows the chat / card.
/// Everything is fed by the official client's state through `ZaloEngine`; window state lives in `ShellModel`.
struct MainShellView: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell
    @State private var resignedAt: Date?

    var body: some View {
        @Bindable var shell = shell
        NavigationSplitView(columnVisibility: $shell.columns) {
            SidebarView()
                .navigationSplitViewColumnWidth(min: 200, ideal: 236, max: 300)
        } content: {
            ContentColumn()
                .navigationSplitViewColumnWidth(min: 300, ideal: 340, max: 440)
        } detail: {
            // A fixed ideal size: the split view sizes columns by their content's ideal size, and the chat's changes with every
            // measuring pass (its lazy message list builds different rows for each height tried). With the inspector open that kept
            // the columns being re-divided at some window widths until AppKit crashed on the endless layout.
            DetailColumn()
                .frame(minWidth: 0, idealWidth: 400, maxWidth: .infinity, minHeight: 0, idealHeight: 600, maxHeight: .infinity)
        }
        .background(HostWindowReader { shell.window = $0 })
        // On the split view, not inside the chat: inside a column it takes over that column's toolbar section.
        .inspector(isPresented: $shell.showInspector) {
            InspectorColumn()
                .inspectorColumnWidth(min: 260, ideal: InspectorRoom.inspectorWidth, max: 440)
        }
        // If SwiftUI or the system dismisses the inspector directly, release the window room and minimum width too.
        .onChange(of: shell.showInspector) { _, shown in
            if !shown { shell.hideInspector() }
        }
        // Selection and call state are watched by a child view: read here, every chat switch (and the call gate it updates)
        // would re-run this whole body, split view and toolbar included.
        .background {
            ShellSelectionWatcher(
                onSelection: { new in
                    EngineLog.shared.write("shell selection \(new.map { String($0.prefix(4)) + "…" } ?? "-")")
                    openSelection(new)
                },
                onCallEnded: { closeIfLocked() })
        }
        .onChange(of: shell.destination) { _, destination in
            EngineLog.shared.write("shell destination \(destination.logName)")
            applyOfficialFilter(destination)
            // Leaving the conversation lists hides the inspector without triggering a simultaneous live-resize teardown on `NSOutlineView`.
            if !destination.showsChat { shell.hideInspector() }
        }
        .onChange(of: engine.conversationExtras.loaded) { _, _ in applyOfficialFilter(shell.destination) }
        // A label deleted here or on another device takes its list with it.
        .onChange(of: engine.conversationExtras.labels.map(\.id)) { _, ids in
            if case .label(let id) = shell.destination, engine.conversationExtras.loaded, !ids.contains(id) { shell.destination = .inbox }
        }
        // A deleted / hidden conversation leaves the detail pane.
        .onChange(of: engine.conversationUI.removal) { _, removal in
            if let removal, let selected = shell.selection, removal.ids.contains(selected) { shell.selection = nil }
        }
        // Hidden-chat state arrived / changed (also from another device): a locked conversation must not stay open in the official chat box.
        .onChange(of: engine.conversationActions.hiddenKnown) { _, _ in openSelection(shell.selection) }
        .onChange(of: engine.conversationActions.hiddenIds) { _, _ in closeIfLocked() }
        .onChange(of: engine.conversationUI.unlockedId) { _, _ in closeIfLocked() }
        // The mailbox lists a snapshot, but what really lets a hidden chat open is the PIN search result: once that no longer holds
        // every listed chat (any other 4-character search replaces it), the mailbox is locked again.
        .onChange(of: engine.conversationUI.pinSearchIds) { _, ids in
            if let listed = shell.unlockedHiddenIds, !listed.allSatisfy(ids.contains) { shell.unlockedHiddenIds = nil }
        }
        // The PIN bypass ends after a real absence (60 s inactive, checked on return); a short focus loss, e.g. the ZaloCall window, keeps it.
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didResignActiveNotification)) { _ in resignedAt = .now }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            if let resignedAt, HiddenStateGuard.shouldRelock(inactiveFor: Date.now.timeIntervalSince(resignedAt)) {
                engine.conversationUI.relock()
                shell.unlockedHiddenIds = nil
            }
            resignedAt = nil
        }
        // `ShellModel` outlives the window (⌘W, reopen hours later), the minute counter above does not: lock everything on the way out.
        .onDisappear { putAway() }
        // The app lock leaves the shell where it is, out of sight.
        .onChange(of: engine.appLock.isLocked) { _, locked in
            if locked { putAway(); return }
            if engine.openConversationId != shell.selection { openSelection(shell.selection) }
            consumeNavigationRequest(engine.navigationRequest)
        }
        // Other views (contacts, notifications…) ask to show a conversation.
        .onChange(of: engine.navigationRequest) { _, id in consumeNavigationRequest(id) }
        // Side-bar actions of message cards (`action.open.tab.chat` / `.tab.contact` / `.grouplist`).
        .onReceive(NotificationCenter.default.publisher(for: SectionRouter.notification)) { note in
            switch (note.object as? String).flatMap(SidebarTarget.init(rawValue:)) {
            case .chats: shell.destination = .inbox
            case .groups: shell.destination = .groups
            case .contacts, nil: shell.destination = .friends
            }
            SectionRouter.wantsGroupList = false
        }
        .task {
            consumeNavigationRequest(engine.navigationRequest)
            applyOfficialFilter(shell.destination)
        }
        // The switcher goes below `disabled` so it is inert during a transfer too.
        .overlay { QuickSwitcher() }
        .disabled(engine.transfer != nil)
        .overlay { TransferOverlay() }
        .conversationPrompts(engine: engine) { id in if shell.selection == id { engine.openConversation(id) } }
        .conversationToast(engine: engine)
        .sheet(item: $shell.groupCompose) { request in CreateGroupSheet(request: request) }
        .sheet(isPresented: $shell.broadcastCompose) { BroadcastSheet() }
        .sheet(item: $shell.aliasEdit) { request in
            AliasSheet(request: request) { text in
                if !text.isEmpty { engine.conversationUI.show(.success, text) }
            }
        }
    }

    /// Opens the conversation in the official client; a hidden one stays closed until its PIN was entered (official OPEN_CONV screen).
    private func openSelection(_ id: String?) {
        // The bypass belongs to the one conversation opened with the PIN.
        if engine.conversationUI.unlockedId != id { engine.conversationUI.dropUnlock() }
        guard let id else { engine.closeConversation(); return }
        // Until the hidden-chat state is known any conversation could be hidden: nothing is opened.
        guard engine.conversationActions.hiddenKnown else { engine.closeConversation(); return }
        if engine.isConversationLocked(id) {
            if engine.unlockFromPINSearch(id) { engine.openConversation(id); return }
            engine.closeConversation()
            engine.conversationPrompt = .unlock(id: id)
        } else {
            engine.openConversation(id)
        }
    }

    /// Nothing private stays reachable while the shell is off the screen.
    private func putAway() {
        // The media viewer is a window of its own: it must not outlive the shell (and keep the Dock icon from reopening it).
        MediaViewer.shared.close()
        engine.conversationUI.relock()
        shell.unlockedHiddenIds = nil
        if let selected = shell.selection, engine.conversationActions.isHidden(selected) {
            closeIfLocked()
            shell.selection = nil
        }
    }

    private func closeIfLocked() {
        // Never under a running call (closing the chat box would disturb it); retried when the call ends.
        if let selected = shell.selection, engine.conversationActions.hiddenKnown, engine.isConversationLocked(selected), !engine.isInCall { engine.closeConversation() }
    }

    private func consumeNavigationRequest(_ id: String?) {
        // Locked: it waits for the code.
        guard let id, !id.isEmpty, !engine.appLock.isLocked else { return }
        // Back to the unfiltered default list so the requested conversation is visible.
        shell.destination = .inbox
        shell.search = ""
        shell.selection = id
        engine.navigationRequest = nil
    }

    /// Mailboxes and labels are lists computed by the official ConvListController: tell it which filter to use.
    private func applyOfficialFilter(_ destination: SidebarDestination) {
        let extras = engine.conversationExtras
        guard extras.loaded, let filter = destination.officialFilter(defaultTab: extras.defaultTab) else { return }
        guard extras.typeFilter != filter.tab.rawValue || extras.labelFilterIds != filter.labelIds else { return }
        engine.setConversationFilter(filter.tab, labelIds: filter.labelIds)
    }
}

/// Invisible: reports selection changes and the end of a call to `MainShellView` without making it observe either.
private struct ShellSelectionWatcher: View {
    let onSelection: (String?) -> Void
    /// A conversation that stayed open during a call is closed once the call is over.
    let onCallEnded: () -> Void
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell

    var body: some View {
        Color.clear
            .accessibilityHidden(true)
            .onChange(of: shell.selection) { _, new in onSelection(new) }
            .onChange(of: engine.isInCall) { _, inCall in if !inCall { onCallEnded() } }
    }
}

// MARK: - Columns

/// Middle column: the list for the sidebar destination.
/// Keeps `List`-backed subviews (`ConversationListColumn`, `CloudListColumn`, `ContactsListColumn`) persistently mounted
/// so AppKit never tears down an `NSOutlineView` mid-resize on macOS 26/27.
private struct ContentColumn: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell

    var body: some View {
        let destination = shell.destination
        let isConv = destination.isConversationList
        let isCloud = destination == .zcloud
        let isMentions = destination == .mentions
        let isContacts = destination.isContacts
        let header = columnHeader

        ZStack {
            ConversationListColumn()
                .opacity(isConv ? 1 : 0)
                .allowsHitTesting(isConv)
                .accessibilityHidden(!isConv)
            MentionListColumn()
                .opacity(isMentions ? 1 : 0)
                .allowsHitTesting(isMentions)
                .accessibilityHidden(!isMentions)
            CloudListColumn()
                .opacity(isCloud ? 1 : 0)
                .allowsHitTesting(isCloud)
                .accessibilityHidden(!isCloud)
            ContactsListColumn(destination: destination)
                .opacity(isContacts ? 1 : 0)
                .allowsHitTesting(isContacts)
                .accessibilityHidden(!isContacts)
        }
        .columnTitle(header.title, subtitle: header.subtitle)
        .toolbar {
            if isContacts {
                if destination == .requests {
                    ToolbarItem {
                        if engine.contacts.loadingRequests {
                            ProgressView().controlSize(.small)
                        } else {
                            Button("Tải lại", systemImage: "arrow.clockwise") { engine.refreshContacts() }
                        }
                    }
                }
                if destination == .groupInvitations {
                    ToolbarItem {
                        Button("Tải lại", systemImage: "arrow.clockwise") {
                            Task { await engine.loadGroupInvitations() }
                        }
                    }
                }
                if destination == .groups {
                    ToolbarItem {
                        Button("Tạo nhóm", systemImage: "person.2.badge.plus") { shell.composeGroup() }
                            .help("Tạo nhóm trò chuyện (⇧⌘N)")
                    }
                }
                if destination != .addFriend {
                    ToolbarItem {
                        Button("Thêm bạn", systemImage: "person.badge.plus") { shell.destination = .addFriend }
                            .help("Thêm bạn bằng số điện thoại")
                    }
                }
            } else {
                ToolbarSpacer(.flexible)
            }
        }
    }

    private var columnHeader: (title: String, subtitle: String) {
        let destination = shell.destination
        switch destination {
        case .inbox, .myCloud, .label, .other, .unread, .strangers, .hidden:
            let title: String = switch destination {
            case .inbox, .myCloud, .label: ConversationExtras.inboxTitle
            case .other: ConversationTypeFilter.other.title
            case .unread: ConversationTypeFilter.unread.title
            case .strangers: "Người lạ"
            case .hidden: "Trò chuyện ẩn"
            default: ConversationExtras.inboxTitle
            }
            let counts = UnreadCounts(engine: engine)
            let unread: Int = switch destination {
            case .other: counts.other
            case .strangers: counts.strangers
            case .unread: engine.visibleConversations.filter { $0.unread > 0 }.count
            case .label(let lid): engine.conversationExtras.labels.first(where: { $0.id == lid }).map { counts.unread(in: $0) } ?? 0
            default: counts.inbox
            }
            let isLocked = destination == .hidden && engine.conversationActions.hasHiddenPIN && shell.unlockedHiddenIds == nil && shell.search.trimmingCharacters(in: .whitespaces).isEmpty
            let activeLabel = shell.search.trimmingCharacters(in: .whitespaces).isEmpty ? engine.conversationExtras.label(filteredBy: destination) : nil
            guard !isLocked, !engine.conversations.isEmpty, engine.conversationActions.hiddenKnown else {
                return (title, activeLabel?.name ?? "")
            }
            let status = unread > 0 ? "\(unread) cuộc trò chuyện chưa đọc" : "Đã đọc hết"
            return (title, activeLabel.map { "\($0.name) · \(status)" } ?? status)

        case .mentions:
            return ("Nhắc bạn", "")

        case .zcloud:
            let sub = engine.cloud.plan.map { "\(CloudFormat.size($0.usage + $0.family)) / \(CloudFormat.size($0.quota))" } ?? ""
            return ("zCloud", sub)

        case .friends:
            return ("Bạn bè", "\(engine.visibleFriends.count) bạn bè")

        case .groups:
            return ("Nhóm và cộng đồng", "\(engine.visibleGroups.count) nhóm")

        case .requests:
            return ("Lời mời kết bạn", "\(engine.contacts.pendingRequestCount) lời mời đang chờ")

        case .groupInvitations:
            return ("Lời mời vào nhóm", "\(engine.groupInvitations?.count ?? 0) lời mời")

        case .addFriend:
            return ("Thêm bạn", "")
        }
    }
}

/// Right column: the chat, contact card or zCloud screen.
private struct DetailColumn: View {
    @Environment(ShellModel.self) private var shell

    var body: some View {
        let destination = shell.destination
        Group {
            if destination.showsChat {
                ConversationDetail(conversationId: shell.selection)
            } else if destination == .zcloud {
                CloudDetailColumn()
            } else {
                ContactsDetailColumn(destination: destination)
            }
        }
    }
}

/// Inspector of the open chat. Shows nothing for a hidden chat that is still locked (the chat itself is not shown either).
private struct InspectorColumn: View {
    @Environment(ZaloEngine.self) private var engine
    @Environment(ShellModel.self) private var shell

    var body: some View {
        if shell.destination.showsChat, engine.conversationActions.hiddenKnown,
           let conversation = ConversationDetail.summary(for: shell.selection, engine: engine),
           !engine.isConversationLocked(conversation.id) {
            // Like the chat frame: the inspector shows nothing of the preview or the unread count.
            ChatInspector(conversation: conversation.withoutActivity)
                .id(conversation.id)
        } else {
            ContentUnavailableView("Không có cuộc trò chuyện", systemImage: "info.circle")
        }
    }
}

// MARK: - Detail

struct ConversationDetail: View {
    @Environment(ZaloEngine.self) private var engine
    let conversationId: String?

    /// The summary the official list knows; for a contact or group without a conversation yet (opened from
    /// Danh bạ) a placeholder built from the contact data — the official chatbox creates the conversation.
    private var conversation: ZaloEngine.ConversationSummary? { Self.summary(for: conversationId, engine: engine) }

    static func summary(for conversationId: String?, engine: ZaloEngine) -> ZaloEngine.ConversationSummary? {
        guard let id = conversationId else { return nil }
        if var known = engine.conversations.first(where: { $0.id == id }) {
            // The official record names My Documents in English; the list, chat and inspector all say "Cloud của tôi".
            if id == engine.selfConversationId { known.name = "Cloud của tôi" }
            return known
        }
        if let friend = engine.contacts.friends.first(where: { $0.id == id }) {
            return .init(id: id, isGroup: false, name: friend.name, avatar: friend.avatar, pinned: false, members: 0, unread: 0, preview: nil)
        }
        if let group = engine.contacts.groups.first(where: { $0.id == id }) {
            return .init(id: id, isGroup: true, name: group.name, avatar: group.avatar, pinned: false, members: group.members, unread: 0, preview: nil)
        }
        // A stranger opened from a phone search or a contact card: the first message creates the conversation.
        if let peer = engine.pendingChatPeers[id] {
            return .init(id: id, isGroup: false, name: peer.name, avatar: peer.avatar, pinned: false, members: 0, unread: 0, preview: nil)
        }
        return nil
    }

    /// Which of the four screens the detail column shows.
    enum Screen: String { case loading, locked, chat, none }

    static func screen(for conversationId: String?, engine: ZaloEngine) -> Screen {
        if conversationId != nil, !engine.conversationActions.hiddenKnown { return .loading }
        guard let conversation = summary(for: conversationId, engine: engine) else { return .none }
        return engine.isConversationLocked(conversation.id) ? .locked : .chat
    }

    /// For the engine log, shapes only: the screen and why (never an id).
    private var logShape: String {
        let id = conversationId
        let listed = id.map { id in engine.conversations.contains { $0.id == id } } ?? false
        let friend = id.map { id in engine.contacts.friends.contains { $0.id == id } } ?? false
        return "screen=\(Self.screen(for: id, engine: engine).rawValue) selected=\(id != nil) self=\(id != nil && id == engine.selfConversationId)"
            + " listed=\(listed) friend=\(friend) convs=\(engine.conversations.count)"
    }

    var body: some View {
        content
            .onChange(of: logShape, initial: true) { _, shape in EngineLog.shared.write("shell detail \(shape)") }
    }

    @ViewBuilder private var content: some View {
        switch Self.screen(for: conversationId, engine: engine) {
        case .loading:
            ProgressView()
        case .locked:
            if let conversation {
                ContentUnavailableView {
                    Label("Trò chuyện ẩn", systemImage: "lock.fill")
                } description: {
                    Text("Nhập mã PIN để mở trò chuyện")
                } actions: {
                    Button("Nhập mã PIN") { engine.conversationPrompt = .unlock(id: conversation.id) }
                        .buttonStyle(.glassProminent)
                }
            }
        case .chat:
            if let conversation {
                // The frame shows who the chat is with, not its preview or unread count: those change with every message
                // sent or received, and handing them down re-ran the whole frame (toolbar, bars, composer) each time.
                let frame = conversation.withoutActivity
                // No `.id(conversation.id)`: the chat view and its toolbar are reused from chat to chat (see `ChatView`).
                ChatView(conversation: frame)
                    .chatToolbar(conversation: frame)
            }
        case .none:
            ContentUnavailableView("Chọn một cuộc trò chuyện", systemImage: "bubble.left.and.bubble.right",
                                   description: Text("Chọn ở danh sách bên cạnh, hoặc nhấn ⌘K để đi tới một cuộc trò chuyện."))
        }
    }
}
