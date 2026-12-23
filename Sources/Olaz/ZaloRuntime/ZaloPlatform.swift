import Foundation

enum ZaloPlatform {
    /// Olaz's own data directory; the official app's `~/Library/Application Support/ZaloData` is never touched.
    static var defaultUserData: URL {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Olaz/ZaloData", isDirectory: true)
    }
}
