#![allow(clippy::expect_used, clippy::unwrap_used)]
//! zCloud lists the stored messages of "Cloud của tôi". Like the official client's background "get full"
//! job, the core walks that conversation's whole history into the store on `StartCloudBackfill` (sent after
//! every `RefreshCloud`: launch and the zCloud tab), without waiting for the user to scroll the chat, and remembers how far it got.

use olaz_core::changes::DirtyKey;
use olaz_core::cloud::CloudBackfillProgress;
use olaz_core::effect::{Effect, HistoryFetchPurpose, StoreOp};
use olaz_core::input::{Command, Input};
use olaz_core::reduce::{ReduceOutput, reduce};
use olaz_core::state::{CoreState, Phase, Profile};
use serde_json::{Map, Value, json};

const ME: &str = "3000101";
const CLOUD: &str = "3000999";
const PREF_KEY: &str = "zcloudBackfill.3000999";

fn ready_state() -> CoreState {
    let mut state = CoreState::default();
    state.session.phase = Phase::Ready;
    state.session.profile = Some(Profile {
        user_id: ME.to_owned(),
        display_name: "Me".to_owned(),
        avatar: None,
        phone: None,
    });
    state.session.self_conversation_id = Some(CLOUD.to_owned());
    state
}

fn file_row(msg_id: u64, cli: u64) -> Value {
    json!({"msgId": msg_id.to_string(), "cliMsgId": cli.to_string(), "uidFrom": ME, "idTo": CLOUD,
           "msgType": "share.file", "ts": "1795000200000",
           "content": {"title": format!("tai-lieu-{msg_id}.pdf"), "href": "https://f.zdn.vn/x.pdf",
                       "params": "{\"fileSize\":\"1200\",\"fileExt\":\"pdf\"}"}})
}

fn delete_row(record_id: u64, target_id: u64, target_cli: u64) -> Value {
    json!({"msgId": record_id.to_string(), "cliMsgId": "1795000009000", "uidFrom": ME, "idTo": CLOUD,
           "msgType": "chat.delete", "ts": "1795000400000",
           "content": {"globalDelMsgId": target_id.to_string(), "clientDelMsgId": target_cli.to_string()}})
}

fn page(rows: Vec<Value>, has_more: bool, last: &str) -> Map<String, Value> {
    serde_json::from_value(json!({
        "error_code": 0,
        "data": {"groupMsgs": rows, "isOld": 0, "hasMore": i64::from(has_more), "lastMsgId": last}
    }))
    .unwrap()
}

/// The backfill fetch in `out`: `(run_gen, cursor, is_old)`.
fn backfill_fetch(out: &ReduceOutput) -> Option<(u64, Option<String>, Option<bool>)> {
    out.effects.iter().find_map(|e| match e {
        Effect::FetchHistoryPageApi {
            conv_id,
            before_msg_id,
            is_old,
            purpose: HistoryFetchPurpose::CloudBackfill { run_gen },
            ..
        } if conv_id == CLOUD => Some((*run_gen, before_msg_id.clone(), *is_old)),
        _ => None,
    })
}

fn saved_ids(out: &ReduceOutput) -> Vec<String> {
    out.effects
        .iter()
        .filter_map(|e| match e {
            Effect::Store(StoreOp::SaveMessages { rows, .. }) => {
                Some(rows.iter().map(|r| r.id.clone()))
            }
            _ => None,
        })
        .flatten()
        .collect()
}

fn saved_progress(out: &ReduceOutput) -> Option<CloudBackfillProgress> {
    out.effects.iter().find_map(|e| match e {
        Effect::Store(StoreOp::SetPreferenceString { key, value }) if key == PREF_KEY => {
            Some(CloudBackfillProgress::decode(value))
        }
        _ => None,
    })
}

/// `StartCloudBackfill` → progress read → returns the generation of the run.
fn start(state: &mut CoreState, progress: Option<&str>) -> (u64, ReduceOutput) {
    let out = reduce(state, Input::Command(Command::StartCloudBackfill));
    let run_gen = out
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::Store(StoreOp::LoadCloudBackfillProgress { key, run_gen })
                if key == PREF_KEY =>
            {
                Some(*run_gen)
            }
            _ => None,
        })
        .expect("StartCloudBackfill starts the backfill of Cloud của tôi");
    let out = reduce(
        state,
        Input::CloudBackfillProgressLoaded {
            run_gen,
            value: progress.map(str::to_owned),
        },
    );
    (run_gen, out)
}

fn answer(state: &mut CoreState, run_gen: u64, page: Map<String, Value>) -> ReduceOutput {
    reduce(
        state,
        Input::CloudBackfillPageFetched {
            run_gen,
            conv_id: CLOUD.to_owned(),
            page: Some(page),
        },
    )
}

#[test]
fn first_walk_saves_every_page_down_to_the_oldest_without_touching_the_chat() {
    let mut state = ready_state();
    let (run_gen, out) = start(&mut state, None);
    assert_eq!(
        backfill_fetch(&out),
        Some((run_gen, None, Some(false))),
        "starts at the newest page"
    );

    let out = answer(
        &mut state,
        run_gen,
        page(
            vec![file_row(7_412_000_000_000_000_300, 1_795_000_000_300)],
            true,
            "7412000000000000200",
        ),
    );
    assert_eq!(saved_ids(&out), vec!["7412000000000000300"]);
    assert_eq!(
        backfill_fetch(&out).map(|f| f.1),
        Some(Some("7412000000000000200".to_owned())),
        "follows lastMsgId to the next older page"
    );
    let progress = saved_progress(&out).expect("progress is saved after each page");
    assert_eq!(progress.head, 7_412_000_000_000_000_300);
    assert_eq!(progress.tail.as_deref(), Some("7412000000000000200"));
    assert!(!progress.done);
    assert!(
        !out.dirty.contains(&DirtyKey::Messages),
        "the backfill never changes a chat window"
    );
    assert!(!state.messages.windows.contains_key(CLOUD));

    let out = answer(
        &mut state,
        run_gen,
        page(
            vec![file_row(7_412_000_000_000_000_100, 1_795_000_000_100)],
            false,
            "0",
        ),
    );
    assert_eq!(saved_ids(&out), vec!["7412000000000000100"]);
    assert_eq!(backfill_fetch(&out), None, "hasMore 0 ends the walk");
    let progress = saved_progress(&out).unwrap();
    assert!(progress.done);
    assert_eq!(progress.head, 7_412_000_000_000_000_300);
    assert!(
        out.effects
            .iter()
            .any(|e| matches!(e, Effect::RefreshCloudData { op_id: None, .. })),
        "the finished walk recomputes the zCloud sizes"
    );
    assert!(
        out.dirty.contains(&DirtyKey::Cloud),
        "and reloads the open zCloud list"
    );
    assert!(state.cloud.snapshot.changed > 0);
}

#[test]
fn a_deleted_file_does_not_come_back_from_an_older_page() {
    let mut state = ready_state();
    let (run_gen, _) = start(&mut state, None);
    // Newest page: the delete record of a file that sits on the next (older) page.
    let out = answer(
        &mut state,
        run_gen,
        page(
            vec![
                file_row(7_412_000_000_000_000_500, 1_795_000_000_500),
                delete_row(
                    7_412_000_000_000_000_400,
                    7_412_000_000_000_000_150,
                    1_795_000_000_150,
                ),
            ],
            true,
            "7412000000000000300",
        ),
    );
    assert_eq!(saved_ids(&out), vec!["7412000000000000500"]);
    let out = answer(
        &mut state,
        run_gen,
        page(
            vec![
                file_row(7_412_000_000_000_000_150, 1_795_000_000_150),
                file_row(7_412_000_000_000_000_140, 1_795_000_000_140),
            ],
            false,
            "0",
        ),
    );
    assert_eq!(
        saved_ids(&out),
        vec!["7412000000000000140"],
        "the deleted file is not saved"
    );
}

#[test]
fn a_finished_walk_only_fetches_what_arrived_since() {
    let mut state = ready_state();
    let done = CloudBackfillProgress {
        head: 7_412_000_000_000_000_300,
        tail: None,
        tail_is_old: false,
        done: true,
    }
    .encode();
    let (run_gen, out) = start(&mut state, Some(&done));
    assert_eq!(
        backfill_fetch(&out).map(|f| f.1),
        Some(None),
        "starts at the newest page"
    );
    let out = answer(
        &mut state,
        run_gen,
        page(
            vec![
                file_row(7_412_000_000_000_000_400, 1_795_000_000_400),
                file_row(7_412_000_000_000_000_300, 1_795_000_000_300),
            ],
            true,
            "7412000000000000250",
        ),
    );
    assert_eq!(
        backfill_fetch(&out),
        None,
        "reaching the stored head stops the walk"
    );
    let progress = saved_progress(&out).unwrap();
    assert_eq!(progress.head, 7_412_000_000_000_000_400);
    assert!(progress.done);
}

#[test]
fn an_unfinished_walk_resumes_its_tail_after_the_new_messages() {
    let mut state = ready_state();
    let partial = CloudBackfillProgress {
        head: 7_412_000_000_000_000_300,
        tail: Some("7412000000000000100".to_owned()),
        tail_is_old: true,
        done: false,
    }
    .encode();
    let (run_gen, _) = start(&mut state, Some(&partial));
    let out = answer(
        &mut state,
        run_gen,
        page(
            vec![file_row(7_412_000_000_000_000_300, 1_795_000_000_300)],
            true,
            "7412000000000000280",
        ),
    );
    assert_eq!(
        backfill_fetch(&out),
        Some((run_gen, Some("7412000000000000100".to_owned()), Some(true))),
        "continues from the saved tail with its isOld"
    );
}

#[test]
fn a_failed_page_stops_and_the_next_refresh_starts_again() {
    let mut state = ready_state();
    let (run_gen, _) = start(&mut state, None);
    let out = reduce(
        &mut state,
        Input::CloudBackfillPageFetched {
            run_gen,
            conv_id: CLOUD.to_owned(),
            page: None,
        },
    );
    assert_eq!(backfill_fetch(&out), None);
    let (next_gen, _) = start(&mut state, None);
    assert!(next_gen > run_gen);
    // A late page of the old run is ignored.
    let out = answer(
        &mut state,
        run_gen,
        page(vec![file_row(7_412_000_000_000_000_900, 1)], false, "0"),
    );
    assert!(saved_ids(&out).is_empty());
}

#[test]
fn refresh_while_running_does_not_start_a_second_walk() {
    let mut state = ready_state();
    let _ = start(&mut state, None);
    let out = reduce(&mut state, Input::Command(Command::StartCloudBackfill));
    assert!(
        !out.effects
            .iter()
            .any(|e| matches!(e, Effect::Store(StoreOp::LoadCloudBackfillProgress { .. })))
    );
}
