import Foundation
import OlazCore

/// How the Rust Signal engine (`olaz-signal`, ADR-015) takes part in 1-1 E2EE.
///
/// * `.off`: JavaScriptCore only (the Rust store failed to load, or explicit test mode).
/// * `.shadow` (default): JS stays authoritative and the only writer of
///   `zaloE2EEPCStoreV1`; Rust decrypts a throw-away copy of every incoming cipher and only
///   compares plaintext.
/// * `.authoritative`: `OLAZ_E2EE_RUST=1` or the `olaz.e2eeRust` UserDefaults bool. Rust decrypts,
///   encrypts and persists the same key; JS is not loaded. Flip back off and JS restores from the
///   Rust-written JSON.
enum E2EERustMode: Sendable, Equatable {
    case off, shadow, authoritative

    static let defaultsKey = "olaz.e2eeRust"

    /// Read once per manager.
    static func resolve(
        env: [String: String] = ProcessInfo.processInfo.environment,
        defaults: UserDefaults = .standard
    ) -> E2EERustMode {
        if let flag = env["OLAZ_E2EE_RUST"] { return flag == "1" ? .authoritative : .shadow }
        if defaults.object(forKey: defaultsKey) as? Bool == true { return .authoritative }
        return .shadow
    }
}

/// What the JS decrypt produced, as the shadow comparator sees it.
enum E2EEShadowJS: Sendable {
    case plain(Data)
    case failed
}

enum E2EEShadowVerdict: Equatable, Sendable {
    case match
    /// JS and Rust both refused (a wrong device candidate, a replay): agreement, not logged.
    case bothFailed
    case mismatch(reason: String)
}

/// Cumulative shadow verdicts for one account, kept in `e2ee-shadow-lifetime.json` next to the account's
/// `history.sqlite3` so the flip evidence survives `engine.log` rotation and restarts (U0b). Shapes only:
/// counts per bucket (`peer` = 1-1 from another user, `own` = a copy from this account's other device;
/// `prekey` / `whisper` cipher type), mismatch reason classes and UTC times. No uid, key or plaintext.
struct E2EEShadowLifetime: Codable, Equatable, Sendable {
    struct Bucket: Codable, Equatable, Sendable {
        var matches = 0
        var mismatches = 0
        /// Shadow plumbing failures (task failure, snapshot export failure), not a Rust verdict.
        var errors = 0
        var bothFailed = 0
        var skipped = 0

        init(matches: Int = 0, mismatches: Int = 0, errors: Int = 0, bothFailed: Int = 0, skipped: Int = 0) {
            self.matches = matches
            self.mismatches = mismatches
            self.errors = errors
            self.bothFailed = bothFailed
            self.skipped = skipped
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            matches = try c.decodeIfPresent(Int.self, forKey: .matches) ?? 0
            mismatches = try c.decodeIfPresent(Int.self, forKey: .mismatches) ?? 0
            errors = try c.decodeIfPresent(Int.self, forKey: .errors) ?? 0
            bothFailed = try c.decodeIfPresent(Int.self, forKey: .bothFailed) ?? 0
            skipped = try c.decodeIfPresent(Int.self, forKey: .skipped) ?? 0
        }

        static func + (a: Bucket, b: Bucket) -> Bucket {
            Bucket(matches: a.matches + b.matches, mismatches: a.mismatches + b.mismatches, errors: a.errors + b.errors,
                   bothFailed: a.bothFailed + b.bothFailed, skipped: a.skipped + b.skipped)
        }
    }

    static let fileName = "e2ee-shadow-lifetime.json"
    static let standardBuckets = ["peer.prekey", "peer.whisper", "own.prekey", "own.whisper"]
    /// A `e2ee-shadow: lifetime` line is logged every this many recorded verdicts (plus at launch).
    static let logEvery = 20

    var version = 1
    /// UTC ISO 8601 time of the first / latest recorded verdict and of the latest mismatch.
    var since: String?
    var last: String?
    var lastMismatch: String?
    var buckets: [String: Bucket] = [:]
    /// Mismatch reason class -> count (`plaintext_differs`, `js_failed_rust_ok`, `rust_error_<kind>`).
    var mismatchReasons: [String: Int] = [:]

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decodeIfPresent(Int.self, forKey: .version) ?? 1
        since = try c.decodeIfPresent(String.self, forKey: .since)
        last = try c.decodeIfPresent(String.self, forKey: .last)
        lastMismatch = try c.decodeIfPresent(String.self, forKey: .lastMismatch)
        buckets = try c.decodeIfPresent([String: Bucket].self, forKey: .buckets) ?? [:]
        mismatchReasons = try c.decodeIfPresent([String: Int].self, forKey: .mismatchReasons) ?? [:]
    }

    var totals: Bucket { buckets.values.reduce(Bucket(), +) }

    /// Recorded verdicts (skips are not verdicts).
    var events: Int {
        let t = totals
        return t.matches + t.mismatches + t.errors + t.bothFailed
    }

    /// `verdict == nil` is a shadow plumbing error.
    mutating func record(_ verdict: E2EEShadowVerdict?, bucket: String, at date: Date) {
        var b = buckets[bucket] ?? Bucket()
        let stamp = Self.stamp(date)
        switch verdict {
        case .match?: b.matches += 1
        case .bothFailed?: b.bothFailed += 1
        case .mismatch(let reason)?:
            b.mismatches += 1
            mismatchReasons[reason, default: 0] += 1
            lastMismatch = stamp
        case nil: b.errors += 1
        }
        buckets[bucket] = b
        if since == nil { since = stamp }
        last = stamp
    }

    mutating func recordSkip(bucket: String) {
        buckets[bucket, default: Bucket()].skipped += 1
    }

    /// `e2ee-shadow: lifetime ...`; each bucket is `m<matches>/x<mismatches>/e<errors>`.
    var summaryLine: String {
        let t = totals
        let names = Self.standardBuckets + buckets.keys.filter { !Self.standardBuckets.contains($0) }.sorted()
        let perBucket = names.map { name -> String in
            let b = buckets[name] ?? Bucket()
            return "\(name)=m\(b.matches)/x\(b.mismatches)/e\(b.errors)"
        }.joined(separator: " ")
        let reasons = mismatchReasons.isEmpty ? "-"
            : mismatchReasons.keys.sorted().map { "\($0):\(mismatchReasons[$0] ?? 0)" }.joined(separator: ",")
        return "e2ee-shadow: lifetime matches=\(t.matches) mismatches=\(t.mismatches) errors=\(t.errors) "
            + "bothFailed=\(t.bothFailed) skipped=\(t.skipped) \(perBucket) reasons=\(reasons) "
            + "since=\(since ?? "-") last=\(last ?? "-")"
    }

    /// `nil` when there is no file yet or it cannot be read (a fresh record is started then).
    static func load(from url: URL) -> E2EEShadowLifetime? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(Self.self, from: data)
    }

    func write(to url: URL) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        try encoder.encode(self).write(to: url, options: .atomic)
    }

    private static func stamp(_ date: Date) -> String {
        date.formatted(Date.ISO8601FormatStyle(timeZone: .gmt))
    }
}

/// Counters readable from the engine (`ZaloEngine.e2eeShadowCounters`). Thread safe.
final class E2EEShadowStats: @unchecked Sendable {
    struct Snapshot: Equatable, Sendable {
        var matches = 0
        /// JS and Rust disagree (different plaintext, or one refused).
        var mismatches = 0
        /// Shadow plumbing failures (not a Rust verdict): task failure, snapshot export failure.
        var errors = 0
        /// Not run: too many shadow jobs already in flight.
        var skipped = 0
        var bothFailed = 0
    }

    /// Cap on concurrent shadow jobs; more are skipped so a big history batch cannot pile up work.
    static let maxInFlight = 8

    private let lock = NSLock()
    private var counts = Snapshot()
    private var inFlight = 0
    /// The account's lifetime record and its file, while attached (shadow mode, account prepared).
    private var lifetime: E2EEShadowLifetime?
    private var lifetimeURL: URL?
    private var revision = 0
    /// Serialises file writes; a write older than the last one written is dropped.
    private let writeLock = NSLock()
    private var writtenRevision = 0

    var snapshot: Snapshot { lock.withLock { counts } }

    var lifetimeSnapshot: E2EEShadowLifetime? { lock.withLock { lifetime } }

    var summaryLine: String {
        let s = snapshot
        return "e2ee-shadow: totals matches=\(s.matches) mismatches=\(s.mismatches) errors=\(s.errors) "
            + "skipped=\(s.skipped) bothFailed=\(s.bothFailed)"
    }

    /// Loads (or starts) the lifetime record kept at `url` and returns its launch line;
    /// `nil` when that file is already attached.
    func attachLifetime(at url: URL) -> String? {
        lock.withLock {
            guard lifetimeURL != url else { return nil }
            let loaded = E2EEShadowLifetime.load(from: url) ?? E2EEShadowLifetime()
            lifetimeURL = url
            lifetime = loaded
            return loaded.summaryLine
        }
    }

    /// Stops recording into the account's file (logout / account switch). Every verdict was already written.
    func detachLifetime() {
        lock.withLock {
            lifetime = nil
            lifetimeURL = nil
        }
    }

    /// Reserves a slot, or counts a skip and returns false.
    func tryBegin(bucket: String) -> Bool {
        lock.withLock {
            if inFlight >= Self.maxInFlight {
                counts.skipped += 1
                lifetime?.recordSkip(bucket: bucket)
                return false
            }
            inFlight += 1
            return true
        }
    }

    /// Records a verdict (`nil` = plumbing error) and persists the lifetime record. Returns the
    /// `e2ee-shadow: lifetime` line every `E2EEShadowLifetime.logEvery` verdicts, for the caller to log.
    @discardableResult
    func finish(_ verdict: E2EEShadowVerdict?, bucket: String, now: Date = Date()) -> String? {
        // The slot is released only after the write, so `waitUntilIdle` also means "on disk".
        defer { lock.withLock { inFlight -= 1 } }
        let pending: (E2EEShadowLifetime, URL, Int)? = lock.withLock {
            switch verdict {
            case .match?: counts.matches += 1
            case .bothFailed?: counts.bothFailed += 1
            case .mismatch?: counts.mismatches += 1
            case nil: counts.errors += 1
            }
            guard var record = lifetime, let url = lifetimeURL else { return nil }
            record.record(verdict, bucket: bucket, at: now)
            lifetime = record
            revision += 1
            return (record, url, revision)
        }
        guard let (record, url, rev) = pending else { return nil }
        writeLock.withLock {
            guard rev > writtenRevision else { return }
            try? record.write(to: url)
            writtenRevision = rev
        }
        return record.events % E2EEShadowLifetime.logEvery == 0 ? record.summaryLine : nil
    }

    /// Releases a slot for a job that never started because the snapshot was unavailable.
    func abandon(bucket: String) { finish(nil, bucket: bucket) }

    var isIdle: Bool { lock.withLock { inFlight == 0 } }

    /// Test / shutdown helper: waits until every started shadow job has recorded its verdict.
    func waitUntilIdle(timeout: Duration = .seconds(20)) async {
        let deadline = ContinuousClock.now + timeout
        while !isIdle, ContinuousClock.now < deadline {
            try? await Task.sleep(for: .milliseconds(5))
        }
    }
}

extension ZaloEngine {
    /// Shadow-mode decrypt counters (matches / mismatches / errors), for a debug view or log line.
    var e2eeShadowCounters: E2EEShadowStats.Snapshot { e2eeManager.shadowStats.snapshot }

    /// The account's cumulative shadow evidence (`e2ee-shadow-lifetime.json`), while shadow mode is on.
    var e2eeShadowLifetime: E2EEShadowLifetime? { e2eeManager.shadowStats.lifetimeSnapshot }

    /// Writes the counters to the engine log (`e2ee-shadow: totals ...`, then `e2ee-shadow: lifetime ...`).
    func logE2EEShadowTotals() {
        EngineLog.shared.write(e2eeManager.shadowStats.summaryLine)
        if let lifetime = e2eeShadowLifetime { EngineLog.shared.write(lifetime.summaryLine) }
    }
}

enum E2EEShadow {
    /// `prekey` / `whisper` from the first framing byte of the base64 cipher (3 = PreKeyWhisperMessage).
    static func cipherType(_ cipherB64: String) -> String {
        guard cipherB64.count >= 4,
              let head = Data(base64Encoded: String(cipherB64.prefix(4))), let first = head.first else {
            return "unknown"
        }
        return first == 3 ? "prekey" : "whisper"
    }

    /// Lifetime bucket: `peer` (1-1 from another user) or `own` (this account's other device), then the cipher type.
    static func bucket(own: Bool, cipher: String) -> String {
        "\(own ? "own" : "peer").\(cipherType(cipher))"
    }

    /// Short, value-free class of a Rust failure: the `CoreError` case name.
    static func errorKind(_ error: Error) -> String {
        guard let core = error as? CoreError else { return "other" }
        switch core {
        case .Parse: return "parse"
        case .Crypto(let message): return "crypto_\(message)"
        case .Internal: return "internal"
        default: return "other"
        }
    }

    /// Value-free class of a `libsignal-protocol.js` decrypt error. The text itself can carry the peer address, so an
    /// unknown one is only `other`. `duplicate`: the key for that counter was already used (a repeated message).
    static func jsErrorKind(_ message: String?) -> String {
        guard let message else { return "js_call" }
        let classes = [
            ("Message key not found", "duplicate"), ("No record for", "no_session"), ("No session found", "no_session"),
            ("Bad MAC", "bad_mac"), ("Over messages into the future", "too_far_ahead"),
            ("Missing Signed PreKey", "no_signed_prekey"), ("Unknown identity key", "identity"), ("Identity key changed", "identity"),
        ]
        return classes.first { message.hasPrefix($0.0) }?.1 ?? "other"
    }

    /// Compares the JS outcome with Rust's. `format` is the JS decrypt format (`string` / `uint32`);
    /// JS returned decoded text or a number, so Rust's raw bytes are normalised the same way.
    static func classify(js: E2EEShadowJS, rust: Result<Data, Error>, format: String) -> E2EEShadowVerdict {
        switch (js, rust) {
        case (.plain(let expected), .success(let bytes)):
            return normalise(bytes, format: format) == expected ? .match : .mismatch(reason: "plaintext_differs")
        case (.plain, .failure(let error)):
            return .mismatch(reason: "rust_error_\(errorKind(error))")
        case (.failed, .success):
            return .mismatch(reason: "js_failed_rust_ok")
        case (.failed, .failure):
            return .bothFailed
        }
    }

    /// JS `utf8d.decode` is lossy; `uint32` reads the first 4 bytes little endian.
    static func normalise(_ bytes: Data, format: String) -> Data {
        if format == "uint32" { return Data(bytes.prefix(4)) }
        return Data(String(decoding: bytes, as: UTF8.self).utf8)
    }

    static func jsPlain(text: String) -> E2EEShadowJS { .plain(Data(text.utf8)) }

    static func jsPlain(number: UInt32) -> E2EEShadowJS {
        .plain(Data([UInt8(number & 0xff), UInt8((number >> 8) & 0xff), UInt8((number >> 16) & 0xff), UInt8((number >> 24) & 0xff)]))
    }

    /// The log line for a verdict (`nil` for outcomes that are only counted). Shapes only.
    static func logLine(_ verdict: E2EEShadowVerdict, type: String) -> String? {
        switch verdict {
        case .match: "e2ee-shadow: match type=\(type)"
        case .mismatch(let reason): "e2ee-shadow: mismatch type=\(type) reason=\(reason)"
        case .bothFailed: nil
        }
    }
}
