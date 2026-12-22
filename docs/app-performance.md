# Performance outside scrolling: launch, incoming messages, opening a chat, search

Scrolling is covered in [chat-scroll-perf.md](chat-scroll-perf.md). This page covers the review done for 0.1.0-beta.10
(PR #54): work that grew with the size of the whole account (every message row, every conversation, every cached group)
when only one thing had changed. The decisions that touch stored state and the change stream are in
[ADR-036](../rust/DECISIONS.md).

The account the numbers come from: a 518 MB store with 404,270 messages (the largest conversation has 88,114), about
700 conversations, groups of up to 1000 members.

## What was measured, and what was not

- **Measured**: the launch repair query on the real store (read-only `sqlite3`), and the offline scroll benchmark
  (`Olaz --scroll-bench`, three interleaved rounds) as a check that scrolling did not get slower.
- **Not measured on a live session**: everything else. Zalo allows one PC session per account, so no probe ran beside the
  running app. Those changes are covered by tests that compare each shortcut with the code it replaced, and by tests
  that fail without the change (marked "red, then green" below).

## Launch

| Before | After | Check |
|---|---|---|
| The E2EE repair (`repair_undecrypted_e2ee_messages`) read every row's `raw_json` with leading-wildcard `LIKE`s on each launch, and ran twice: Swift `loadLocalAccountState`, then Rust `load_local_account_from_store`. | Each row is scanned once. The `e2eeRepairRowid2` preference holds the highest `rowid` already scanned; both sides read and write it. | Measured: 2.21 s to 0.01 s per call (`SCAN messages` to `SEARCH … USING INTEGER PRIMARY KEY (rowid>?)`). |
| SQLite's default 2 MB page cache; sorter spills to temp files. | 16 MB page cache per connection and `temp_store=MEMORY`, set per connection and not stored in the file. | Test. |

The first launch after the update still scans the whole table once to set the mark.

## Each incoming message

| Before | After | Check |
|---|---|---|
| Every applied batch rewrote all ~700 conversation rows in one IMMEDIATE transaction, under the store mutex. | `Store::save_conversations` skips rows equal to its last write for that id. | Rust tests. |
| `onParsedEventsReceived` took two main-actor hops per plain chat frame, on the serial host worker, to feed a trace that only tests install. `showTyping` waited for the mirror to drain, then did nothing. | Both return at once when no host trace is installed (`ZaloEngine.hasHostTrace`, readable off the main actor). | Recorder suites. |
| Envelope decryption (JSON parse, cipher scan, re-serialization) of every non-plain frame, long-poll batch and history page ran on the main actor. | One short hop reads the account id; the rest runs on the caller. Same output bytes. | Swift tests. |
| Any group event re-parsed the detail JSON of every cached group on the main actor. | `applyGroupsMirror` parses only the groups whose JSON changed, and writes nothing when none did. | `MirrorPerfTests`. |
| `ChatView.body` (toolbar, bars, composer) ran again whenever the open chat's preview or unread count changed, which is every message sent or received. | The chat frame and the inspector get `ConversationSummary.withoutActivity`. The read tracker reads the unread count from the engine. | Red, then green: two body runs per received-and-read message, then none (`ChatFrameRenderTests`). Mark-read is unchanged. |

## Opening a chat, older history, sending

| Before | After | Check |
|---|---|---|
| One page of 50 older messages queued 50 `Reset` ops: the core cloned the whole window 50 times and shipped it whole, and Swift rebuilt every message. | A `Reset` window is cloned once per publish. A row not newer than the window's last message ships as a `Patch` upsert; Swift looks ids up through an index and sorts once per run of inserts. | Rust tests replay the Swift patch; `MirrorPerfTests` compares with a sort per insert. 275/275 recorded cases unchanged. |
| After every open and every older page, five identity preferences were read and JSON-decoded on the main actor. | The last bytes and their decoded value are kept; unchanged bytes cost a byte compare. | `MirrorPerfTests`. |
| Every open serialized the detail JSON of every cached group to seed contacts, a field the core's seed never read. | The seed leaves the field out; the poll helpers still get it. | Swift tests. |
| Row building called `Calendar.startOfDay` for every message on every change. | The calendar is asked when a date leaves the day last looked up. | `MirrorPerfTests`, across daylight-saving days. |
| When the server acknowledged a sent message, its row changed id (client id to message id): the list took it for a new row, was rebuilt in full and scrolled once more. | The row's state moves to the new id first (`ChatListController.adoptAcknowledgedIds`), so one row changes in place. | Red, then green: no full rebuild, also for the first message of a day (`ChatListLayoutTests`). |

Before this change the row's host was already reused through the per-kind pool. What the change removes is the full
list rebuild and the second scroll.

## In-chat search

| Before | After | Check |
|---|---|---|
| A search page ran inside the serial store worker, awaited, with the store mutex held. A rare or absent term in a long conversation scanned for seconds, and every save of an incoming message waited behind it. | The scan runs on a read-only connection owned by the store worker and is not awaited in the worker loop. It starts when the worker reaches the op, so every write queued before it is visible. | Red, then green: with a 40,000-row conversation, a save queued behind the search finishes first. |

`Drain` (`flush_store`, `settle`, detach) still waits for running scans, so entry points that flush the store, such
as opening a chat, still wait for a scan in progress, as they did before.

Since beta 13 this search reads the index of the next section, filtered by conversation (ADR-038), and scans only while
that index cannot answer. In a chat of 40,000 messages a word nobody wrote takes 0.6 ms instead of 399 ms; common words
take about 50 ms either way. A newer search ends an older one.

## Search across conversations

The sidebar search finds messages in every conversation through an FTS5 index in its own file next to the store
(ADR-037). On a synthetic store of 404,270 messages: 7.7 s for the first build (in the background, once), then 0.6 to
40 ms per search. `cargo test --release -p olaz-store global_search_timing -- --ignored --nocapture` repeats it.
On the real account (a 527 MB store) the first build took 11 s and the file is 31.8 MB; search times were not measured there.

## Lists, search fields, media

- Mention suggestions and the inspector's full member list build rows lazily (a 1000-member group built ~1000 rows).
- `ZaloEngine.contactFold` remembers its results: the friends, new-group and Cloud search fields folded every name
  through the FFI on every keystroke.
- The sidebar counts friends without building the filtered array; the column header and the Cloud conversation rows are
  computed once per pass.
- The decoded image cache keeps up to 4000 entries (was 600, fewer than the avatars of the conversation list) under the
  same 160 MB cost limit. Its real footprint can grow towards that limit.
- "Sao chép hình ảnh" decodes and encodes off the main actor. The media viewer cancels neighbour preloads that are no
  longer needed. GIF picker thumbnails go through `RemoteImage`.
- Phone sync writes `cachedProfiles` once per page of profiles, not once per profile.

## Locking and unlocking (`⌘L`)

The shell stays mounted under an AppKit cover (`AppLockCover`) instead of being taken down and built again. Measured on
an M1 Pro, release build, made-up data, 12 runs each way: the longest freeze when unlocking went from 428 ms to 92 ms,
about 55 ms of it checking the code. Locking takes about 70 ms before the fade starts. With a sheet or popover open, in
full screen or with the window closed the shell is still rebuilt. `OLAZ_BENCH_MODE=lock Olaz --scroll-bench` repeats it.

## Scroll benchmark, as a regression check

1200 messages, 60 Hz display, three interleaved rounds, medians. "Base" is the commit before PR #54.

| pass | base: M instr / 1000 pt | beta.10 | base: main CPU ms/frame | beta.10 |
|---|---|---|---|---|
| drag up, cold | 546 | 541 | 6.24 | 6.31 |
| drag down, warm | 228 | 226 | 6.67 | 6.75 |
| fling up | 329 | 331 | 6.75 | 6.79 |
| fling down | 162 | 166 | 7.25 | 7.16 |
| live chat, drag up | 901 | 911 | 7.04 | 6.47 |
| older pages landing | — | — | 13.26 | 12.35 |

The differences are within the noise of the run. The benchmark does not start the core and sends nothing, so it says
nothing about the changes above.

## Tests to run

`swift test` can stop in the Swift Testing part with exit code 0 and no summary (see `CLAUDE.md`). Run the suite the
way `scripts/gate-core.sh` and CI do: `swift test --no-parallel --skip "$TIMING_SWIFT"`, check the log with
`scripts/check-test-summary.py`, then run the timing tests alone on a quiet machine.

## Not done

- **Per-frame rebuilds in the core actor.** The identity snapshot is rebuilt two to four times per frame and the
  conversation list is re-sorted and cloned per frame. Off the main thread; a missed invalidation would show stale
  sender names.
- **The shell body.** `MainShellView.body` reads label and hidden-chat state, so it runs again when the list reorders.
- **Store queries.** `DELETE_PROVISIONAL_TWINS_SQL` scans `messages` on every store open (0.19 s measured). The
  shared-media and Cloud queries sort with `raw_json` attached and compute JSON per media row.
- **Media.** Bubbles and grid tiles download the HD URL (a product decision: the viewer would then fetch HD on open).
  Notification avatars are composed on the main actor. Pasting a large image encodes PNG on the main actor.
- **Opening a chat** writes its whole window back to the core. Skipping the write could drop optimistic rows that are
  still being sent.
- **Transport.** The long-poll ticks every 4 s with no back-off while offline. It used to be the only cover for a half-open
  socket after sleep. The WebSocket now ends a session after two unanswered pings and is replaced on wake and when the
  network returns (PR #84), so the long-poll can be relaxed once that is confirmed on a live session.
