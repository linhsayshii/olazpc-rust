import Foundation

/// A member waiting for join approval, mirrored from `olaz-core` (U10; endpoints in `olaz-api` `groups.rs`).
struct GroupPendingMember: Identifiable, Equatable, Sendable {
    let id: String
    var name: String
    var avatar: URL?
}

/// The group's join link (`link/detail`): {link, expiration_date, enabled}.
struct GroupLink: Equatable, Sendable {
    var link: String
    var enabled: Bool
}
