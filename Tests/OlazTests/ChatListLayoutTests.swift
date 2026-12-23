import AppKit
import OlazCore
import SwiftUI
import Testing
@testable import Olaz

/// The AppKit-backed message list (`ChatListController`): a chat opens at its newest row, an older page prepended above
/// leaves the reader's row where it was, and a new message at the bottom keeps the list at the bottom once scrolled there.
/// Day separators stand in for rows (they need nothing from the environment); heights are measured as in the app.
@MainActor
@Suite struct ChatListLayoutTests {
    private func rows(_ range: ClosedRange<Int>) -> [ChatRow] {
        range.map { ChatRow(id: "r\($0)", kind: .day(Date(timeIntervalSince1970: Double($0) * 86_400))) }
    }

    private func makeList(height: CGFloat = 400) -> ChatListController {
        let list = ChatListController()
        list.scrollView.frame = NSRect(x: 0, y: 0, width: 500, height: height)
        return list
    }

    private func show(_ list: ChatListController, _ rows: [ChatRow], conversation: String = "c1", insets: EdgeInsets = EdgeInsets()) {
        list.update(conversationId: conversation, rows: rows, isGroup: false, newestId: nil, highlightedId: nil,
                    loadingOlder: false, insets: insets, environment: EnvironmentValues())
    }

    @Test func opensAtTheNewestRow() {
        let list = makeList()
        show(list, rows(1...200))
        #expect(list.isAtBottom)
        let last = try! #require(list.offsetOnScreen(of: "r200"))
        #expect(last > 0 && last < 400)
    }

    @Test func prependedPageKeepsTheReadersRowInPlace() throws {
        let list = makeList()
        show(list, rows(100...200))
        list.scrollForTesting(to: 600)
        let before = try #require(list.offsetOnScreen(of: "r120"))
        show(list, rows(50...200))
        let after = try #require(list.offsetOnScreen(of: "r120"))
        #expect(abs(after - before) < 0.5)
        #expect(!list.isAtBottom)
    }

    /// At the very top the first row is the day's separator, which an older page of the same day renames.
    @Test func prependedPageOfTheSameDayKeepsTheReaderInPlaceAtTheTop() throws {
        let day = { (first: Int) in ChatRow(id: "\(ChatRow.dayPrefix)r\(first)", kind: .day(Date(timeIntervalSince1970: 0))) }
        let list = makeList()
        show(list, [day(100)] + rows(100...200))
        list.scrollForTesting(to: 0)
        let before = try #require(list.offsetOnScreen(of: "r100"))
        show(list, [day(50)] + rows(50...200))
        let after = try #require(list.offsetOnScreen(of: "r100"))
        #expect(abs(after - before) < 0.5)
    }

    @Test func staysAtTheBottomWhenTheChatChangesBelowAnotherConversation() throws {
        let list = makeList()
        show(list, rows(1...50))
        #expect(list.isAtBottom)
        // Opening another chat starts at its own bottom, whatever the previous position was.
        list.scrollForTesting(to: 0)
        show(list, rows(300...420), conversation: "c2")
        #expect(list.isAtBottom)
        #expect(list.offsetOnScreen(of: "r1") == nil)
    }

    @Test func rowsAboveTheScreenChangingDoNotMoveWhatIsShown() throws {
        let list = makeList()
        show(list, rows(1...200))
        list.scrollForTesting(to: 3000)
        // A row on screen (rows further away may still get their real height later and move; what is shown may not).
        let shown = try #require((1...200).map { "r\($0)" }.first { (list.offsetOnScreen(of: $0) ?? -1) > 50 })
        let before = try #require(list.offsetOnScreen(of: shown))
        // A row above the screen goes away (deleted message).
        var changed = rows(1...200)
        changed.remove(at: 10)
        show(list, changed)
        let after = try #require(list.offsetOnScreen(of: shown))
        #expect(abs(after - before) < 0.5, "\(shown) before \(before) after \(after) \(list.debugGeometry)")
    }

    /// New messages arriving while the reader is up in the history do not move the rows being read.
    @Test func newMessagesBelowDoNotMoveTheReader() throws {
        let list = makeList()
        show(list, rows(1...200))
        list.scrollForTesting(to: 3000)
        let shown = try #require((1...200).map { "r\($0)" }.first { (list.offsetOnScreen(of: $0) ?? -1) > 50 })
        let before = try #require(list.offsetOnScreen(of: shown))
        show(list, rows(1...205))
        let after = try #require(list.offsetOnScreen(of: shown))
        #expect(abs(after - before) < 0.5)
        #expect(list.offsetOnScreen(of: "r205") != nil)
        #expect(!list.isAtBottom)
    }

    /// The composer and pinned bar take their room after the chat opened: the newest row ends up just above the composer.
    @Test func barsArrivingAfterOpeningKeepTheNewestRowAboveTheComposer() throws {
        let list = makeList(height: 400)
        let all = rows(1...100)
        show(list, all)
        show(list, all, insets: EdgeInsets(top: 32, leading: 0, bottom: 57, trailing: 0))
        #expect(list.isAtBottom)
        let last = try #require(list.offsetOnScreen(of: "r100"))
        #expect(last < 400 - 57 && last > 400 - 57 - 120)
    }

    // MARK: A sent message taking its server id

    private func mine(_ id: String, clientId: String, at seconds: Double, text: String = "Đã gửi nhé") -> ChatMessage {
        var m = ChatMessage(
            id: id, conversationId: "c1", senderId: "me", senderName: "Bạn", senderAvatar: nil, isMine: true, kind: .text,
            text: text, date: Date(timeIntervalSince1970: seconds), status: .sent, quote: nil, reactions: [], isE2EE: false
        )
        m.clientId = clientId
        return m
    }

    private func row(_ m: ChatMessage) -> ChatRow {
        ChatRow(id: m.id, kind: .message(m, first: true, last: true, status: false))
    }

    /// Message rows read the engine and the shell from the environment.
    private func messageEnvironment() throws -> (EnvironmentValues, URL) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("olaz-chatlist-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var environment = EnvironmentValues()
        environment[ZaloEngine.self] = ZaloEngine(dataDirectory: dir, useKeychain: false)
        environment[ShellModel.self] = ShellModel()
        return (environment, dir)
    }

    private func show(_ list: ChatListController, _ rows: [ChatRow], environment: EnvironmentValues) {
        list.update(conversationId: "c1", rows: rows, isGroup: false, newestId: rows.last?.id, highlightedId: nil,
                    loadingOlder: false, insets: EdgeInsets(), environment: environment)
    }

    /// A reused host must not carry a file card's state into another file's row, and keeps it when the message takes its server id.
    @Test func cardStateBelongsToItsMessage() {
        func identity(_ id: String, clientId: String, kind: ChatMessage.Kind) -> String? {
            var m = mine(id, clientId: clientId, at: 0)
            m.kind = kind
            return ChatRowModel(row: row(m), isGroup: false, isNewest: false, isHighlighted: false).stateIdentity
        }
        let file = ChatMessage.Kind.file(name: "a.pdf", size: 1, url: nil)
        #expect(identity("1", clientId: "", kind: file) != identity("2", clientId: "", kind: file))
        #expect(identity("7000", clientId: "1", kind: file) == identity("1", clientId: "1", kind: file))
        #expect(identity("1", clientId: "1", kind: .text) == nil)
    }

    /// The server acknowledges the newest message: its row keeps its host and its place, and the list is not rebuilt.
    @Test func acknowledgedNewestRowKeepsItsHostAndPlace() throws {
        let (environment, dir) = try messageEnvironment()
        defer { try? FileManager.default.removeItem(at: dir) }
        let list = makeList()
        let sent = mine("900001", clientId: "900001", at: 100 * 86_400)
        show(list, rows(1...60) + [row(sent)], environment: environment)
        #expect(list.isAtBottom)
        let host = try #require(list.hostViewForTesting(of: "900001"))
        let before = try #require(list.offsetOnScreen(of: "900001"))
        let applies = list.fullApplyCountForTesting

        let acknowledged = mine("7000000000001", clientId: "900001", at: 100 * 86_400)
        show(list, rows(1...60) + [row(acknowledged)], environment: environment)
        #expect(list.fullApplyCountForTesting == applies)
        #expect(list.hostViewForTesting(of: "7000000000001") === host)
        #expect(list.hostViewForTesting(of: "900001") == nil)
        #expect(list.offsetOnScreen(of: "900001") == nil)
        let after = try #require(list.offsetOnScreen(of: "7000000000001"))
        #expect(abs(after - before) < 0.5)
        #expect(list.isAtBottom)
    }

    /// The acknowledged message is the first of its day: the day separator, named after it, is renamed with it.
    @Test func acknowledgedFirstMessageOfADayRenamesItsSeparatorToo() throws {
        let (environment, dir) = try messageEnvironment()
        defer { try? FileManager.default.removeItem(at: dir) }
        let list = makeList()
        let day = Date(timeIntervalSince1970: 100 * 86_400)
        let sent = mine("900002", clientId: "900002", at: 100 * 86_400)
        show(list, rows(1...60) + [ChatRow(id: ChatRow.dayPrefix + "900002", kind: .day(day)), row(sent)], environment: environment)
        let separator = try #require(list.offsetOnScreen(of: ChatRow.dayPrefix + "900002"))
        let applies = list.fullApplyCountForTesting

        let acknowledged = mine("7000000000002", clientId: "900002", at: 100 * 86_400)
        show(list, rows(1...60) + [ChatRow(id: ChatRow.dayPrefix + "7000000000002", kind: .day(day)), row(acknowledged)],
             environment: environment)
        #expect(list.fullApplyCountForTesting == applies)
        let renamed = try #require(list.offsetOnScreen(of: ChatRow.dayPrefix + "7000000000002"))
        #expect(abs(renamed - separator) < 0.5)
        #expect(list.offsetOnScreen(of: ChatRow.dayPrefix + "900002") == nil)
        #expect(list.isAtBottom)
    }

    /// The acknowledged message also moves (the server's time put it after a message that arrived meanwhile): the list is
    /// rebuilt, and the row still keeps its host under the new id.
    @Test func acknowledgedRowThatMovesKeepsItsHost() throws {
        let (environment, dir) = try messageEnvironment()
        defer { try? FileManager.default.removeItem(at: dir) }
        let list = makeList()
        let sent = mine("900003", clientId: "900003", at: 100 * 86_400)
        let other = mine("7000000000009", clientId: "900009", at: 100 * 86_400 + 1, text: "Tin khác")
        show(list, rows(1...60) + [row(sent), row(other)], environment: environment)
        let host = try #require(list.hostViewForTesting(of: "900003"))

        let acknowledged = mine("7000000000010", clientId: "900003", at: 100 * 86_400 + 2)
        show(list, rows(1...60) + [row(other), row(acknowledged)], environment: environment)
        #expect(list.hostViewForTesting(of: "7000000000010") === host)
        #expect(list.hostViewForTesting(of: "900003") == nil)
        let first = try #require(list.offsetOnScreen(of: "7000000000009"))
        let second = try #require(list.offsetOnScreen(of: "7000000000010"))
        #expect(first < second)
        #expect(list.isAtBottom)
    }

    /// A list that still holds the row under its client id is not a rename.
    @Test func aRowKeptUnderItsClientIdIsNotRenamed() throws {
        let (environment, dir) = try messageEnvironment()
        defer { try? FileManager.default.removeItem(at: dir) }
        let list = makeList()
        let sent = mine("900004", clientId: "900004", at: 100 * 86_400)
        show(list, rows(1...60) + [row(sent)], environment: environment)
        let host = try #require(list.hostViewForTesting(of: "900004"))
        let copy = mine("7000000000004", clientId: "900004", at: 100 * 86_400 + 1)
        show(list, rows(1...60) + [row(sent), row(copy)], environment: environment)
        #expect(list.hostViewForTesting(of: "900004") === host)
        #expect(list.offsetOnScreen(of: "7000000000004") != nil)
    }

    /// A bank card row re-uses the view of a card from another chat: it must show its own account, never the other one.
    @Test func aRecycledBankCardShowsItsOwnAccount() async throws {
        let (environment, dir) = try messageEnvironment()
        defer { try? FileManager.default.removeItem(at: dir) }
        func card(_ id: String, number: String) -> ChatRow {
            let url = URL(string: "https://zinst-stc.zadn.vn/static/3m/11845/test-\(number)")!
            BankCardBubble.faces[url] = BankCardFaceRecord(bankName: "Ngân hàng", number: number, caption: "", background: "", logo: "", qr: "")
            var m = mine(id, clientId: "", at: 100 * 86_400)
            m.kind = .bankCard(url: url)
            return row(m)
        }
        func open(_ list: ChatListController, _ row: ChatRow, conversation: String) async throws -> (view: NSView, pixels: Data) {
            list.update(conversationId: conversation, rows: [row], isGroup: false, newestId: nil, highlightedId: nil,
                        loadingOlder: false, insets: EdgeInsets(), environment: environment)
            let view = try #require(list.hostViewForTesting(of: row.id))
            for _ in 0..<6 {
                view.layoutSubtreeIfNeeded()
                try? await Task.sleep(for: .milliseconds(30))
            }
            let rep = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: rep)
            return (view, try #require(rep.tiffRepresentation))
        }
        let own = card("1", number: "1111111111"), theirs = card("2", number: "8888888888")
        let list = makeList()
        let first = try await open(list, own, conversation: "c1")
        let recycled = try await open(list, theirs, conversation: "c2")
        #expect(recycled.view === first.view)
        let fresh = try await open(makeList(), theirs, conversation: "c2")
        #expect(recycled.pixels == fresh.pixels)
        #expect(recycled.pixels != first.pixels)
    }

    @Test func onlyAnOwnMessageTakingItsServerIdCountsAsAnAcknowledgement() {
        let acknowledged = mine("7000000000001", clientId: "900001", at: 1)
        #expect(ChatRow.isAcknowledgement(of: "900001", newLast: acknowledged))
        // A different previous last message, the optimistic row itself, an incoming message, an empty list.
        #expect(!ChatRow.isAcknowledgement(of: "r60", newLast: acknowledged))
        #expect(!ChatRow.isAcknowledgement(of: "900001", newLast: mine("900001", clientId: "900001", at: 1)))
        var incoming = acknowledged
        incoming.isMine = false
        #expect(!ChatRow.isAcknowledgement(of: "900001", newLast: incoming))
        #expect(!ChatRow.isAcknowledgement(of: "900001", newLast: nil))
    }
}
