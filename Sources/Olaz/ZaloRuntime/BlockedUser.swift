import Foundation

/// A blocked account (official blocked-friends list), mirrored from `olaz-core` (U9).
struct BlockedUser: Identifiable, Equatable, Sendable {
    let id: String
    var name: String
    var avatar: URL?
}
