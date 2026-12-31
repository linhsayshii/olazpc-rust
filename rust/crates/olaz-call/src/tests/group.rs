//! Group calls between several engines, over [`FakeGroup`].

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::{Phone, eventually, phone};
use crate::link::lock;
use crate::testing::{FakeGroup, group_account};
use crate::{CallPhase, EndReason, Group, GroupMember, MemberState, Person, VideoFrame};

/// What an app was told about a group call.
#[derive(Default)]
pub struct Seen {
    pub off: AtomicBool,
    pub members: Mutex<Vec<GroupMember>>,
    pub speaking: Mutex<BTreeMap<u32, bool>>,
    pub frames: Mutex<Vec<(u32, VideoFrame)>>,
}

const ID: [u32; 4] = [100_000_001, 100_000_002, 100_000_003, 100_000_004];

fn phones<const N: usize>() -> (Arc<FakeGroup>, [Phone; N]) {
    let server = FakeGroup::start(N);
    let phones = std::array::from_fn(|side| {
        let phone = phone(server.signals(side));
        server.connect(side, &phone.engine);
        phone
    });
    (server, phones)
}

fn person(side: usize) -> Person {
    Person {
        user_id: group_account(side),
        name: format!("Bạn {side}"),
        avatar: String::new(),
    }
}

fn group(sides: &[usize]) -> Group {
    Group {
        group_id: "123456789012345678".to_owned(),
        name: "Nhà".to_owned(),
        avatar: String::new(),
        people: sides.iter().map(|s| person(*s)).collect(),
    }
}

impl Phone {
    fn member(&self, side: usize) -> Option<GroupMember> {
        let members = lock(&self.app.group.members);
        members.iter().find(|m| m.id == ID[side]).cloned()
    }

    #[track_caller]
    fn sees(&self, side: usize, check: impl Fn(&GroupMember) -> bool) -> impl Future<Output = ()> {
        eventually(move || self.member(side).is_some_and(|m| check(&m)))
    }

    async fn rings(&mut self, video: bool) {
        let incoming = CallPhase::Incoming {
            video,
            name: "Nhà".to_owned(),
            avatar: String::new(),
        };
        assert_eq!(self.next().await, incoming);
    }
}

async fn connect(phones: &mut [Phone], video: bool) {
    let (host, others) = phones.split_first_mut().unwrap();
    let invited: Vec<_> = (1..=others.len()).collect();
    host.engine.start_group(group(&invited), video).unwrap();
    assert_eq!(host.next().await, CallPhase::Calling { video });
    for phone in others.iter_mut() {
        phone.rings(video).await;
        phone.engine.answer(phone.id(), true);
        phone.until(CallPhase::Connected { video }).await;
    }
    host.until(CallPhase::Connected { video }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn three_people_talk() {
    let (server, mut phones) = phones::<3>();
    connect(&mut phones, false).await;
    let [a, b, c] = &mut phones;
    for phone in [&*a, b, c] {
        phone.hears(true).await;
    }
    {
        let members = lock(&a.app.group.members).clone();
        let names: Vec<_> = members.iter().map(|m| (m.id, m.name.as_str())).collect();
        assert_eq!(names[..2], [(ID[1], "Bạn 1"), (ID[2], "Bạn 2")]);
        assert!(members[2].own && members[2].host);
    }
    c.sees(0, |m| m.host && m.state == MemberState::Joined)
        .await;
    c.sees(2, |m| m.own).await;
    eventually(|| lock(&c.app.group.speaking).get(&ID[1]) == Some(&true)).await;

    // C hears both: one silent voice is not enough.
    a.engine.set_muted(a.id(), true);
    c.sees(0, |m| m.muted).await;
    eventually(|| lock(&c.app.group.speaking).get(&ID[0]) == Some(&false)).await;
    c.hears(true).await;
    b.engine.set_muted(b.id(), true);
    c.hears(false).await;
    a.hears(true).await;

    // One goes, the others stay.
    b.engine.hang_up(b.id());
    b.until(CallPhase::Ended(EndReason::HungUp)).await;
    c.sees(1, |m| m.state == MemberState::Left).await;
    a.hears(true).await;
    eventually(|| server.sent(1).ends_with(&[12438, 12446])).await;
    // The one who began it ends it.
    a.engine.hang_up(a.id());
    c.until(CallPhase::Ended(EndReason::PeerHungUp)).await;
    a.until(CallPhase::Ended(EndReason::HungUp)).await;
    assert!(!c.app.audio_on.load(Ordering::Relaxed));
    assert_eq!(server.sent(0)[..3], [12433, 12434, 12098]);
    assert!(!server.sent(2).contains(&12438), "it was over already");
}

/// A friend's video call in a group ended by itself (2026-12-28). Whoever says that a call is over
/// may mean one member only; the others' sound tells.
#[tokio::test(flavor = "multi_thread")]
async fn a_call_goes_on_while_the_others_talk() {
    let (server, mut phones) = phones::<3>();
    connect(&mut phones, false).await;
    let [a, b, c] = &mut phones;
    c.hears(true).await;
    let host_left = json!({"id": c.id(), "fromId": ID[0]});
    server.deliver(2, "group_end_call", &host_left);
    server.says_over.store(true, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(3)).await;
    for phone in [&mut *a, b, c] {
        while let Ok(phase) = phone.updates.try_recv() {
            assert!(!matches!(phase, CallPhase::Ended(_)), "{phase:?}");
        }
        phone.hears(true).await;
    }

    // The one who began it goes, the other two stay until one of them goes too.
    a.engine.hang_up(a.id());
    b.sees(0, |m| m.state == MemberState::Left).await;
    b.hears(true).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    b.hears(true).await;
    c.engine.hang_up(c.id());
    b.until(CallPhase::Ended(EndReason::PeerHungUp)).await;
}

#[tokio::test(start_paused = true)]
async fn refused_pings_do_not_end_a_call_that_is_heard() {
    let (server, mut phones) = phones::<2>();
    connect(&mut phones, false).await;
    let [_a, b] = &mut phones;
    // The media threads run on the real clock.
    let real =
        |ms| tokio::task::spawn_blocking(move || std::thread::sleep(Duration::from_millis(ms)));
    real(300).await.unwrap();
    server.pings_refused.store(true, Ordering::Relaxed);
    let before = server.sent(1).len();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let pings = server.sent(1)[before..]
        .iter()
        .filter(|c| **c == 12097)
        .count();
    assert!(pings >= 10, "{pings}");
    while let Ok(phase) = b.updates.try_recv() {
        assert!(!matches!(phase, CallPhase::Ended(_)), "{phase:?}");
    }

    // A dead line still ends it.
    server.stop.store(true, Ordering::Relaxed);
    real(12_500).await.unwrap();
    b.until(CallPhase::Ended(EndReason::ConnectionLost)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_without_a_microphone_still_hears() {
    let (_server, mut phones) = phones::<2>();
    phones[1].app.no_microphone.store(true, Ordering::Relaxed);
    connect(&mut phones, false).await;
    let [a, b] = &mut phones;
    b.until(CallPhase::OwnMicrophone(false)).await;
    b.hears(true).await;
    a.hears(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_camera_has_its_own_picture() {
    let (_server, mut phones) = phones::<3>();
    connect(&mut phones, true).await;
    let [a, b, c] = &mut phones;
    for side in 0..3 {
        c.sees(side, |m| m.camera).await;
    }
    let picture = |fill: u8| {
        let mut frame = vec![0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65];
        frame.extend([fill; 20_000]);
        frame
    };
    let cameras = [&*a, b].map(|p| lock(&p.app.camera).clone().unwrap());
    // Nothing was seen of them, so C asks.
    for camera in &cameras {
        eventually(|| camera.take_key_frame_wanted()).await;
        assert!(camera.bit_rate() <= 700_000);
    }
    for i in 0..5 {
        cameras[0].send(&picture(7), i * 40_000);
        cameras[1].send(&picture(9), i * 40_000);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let whole = |of: u32, fill: u8| {
        let frames = lock(&c.app.group.frames);
        let own: Vec<_> = frames.iter().filter(|(id, _)| *id == of).collect();
        own.len() == 5 && own.iter().all(|(_, f)| f.key && f.annexb == picture(fill))
    };
    eventually(|| whole(ID[0], 7) && whole(ID[1], 9)).await;

    a.engine.set_camera(a.id(), false);
    a.until(CallPhase::OwnCamera(false)).await;
    c.sees(0, |m| !m.camera).await;
    c.sees(1, |m| m.camera).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_comes_later() {
    let (server, mut phones) = phones::<4>();
    connect(&mut phones[..2], false).await;
    let [a, b, c, d] = &mut phones;
    b.engine.add_people(b.id(), vec![person(2)]);
    c.rings(false).await;
    b.sees(2, |m| m.name == "Bạn 2" && m.state == MemberState::Invited)
        .await;
    a.sees(2, |m| m.state == MemberState::Invited).await;
    c.engine.answer(c.id(), false);
    c.hears(true).await;
    a.sees(2, |m| m.state == MemberState::Joined).await;
    a.engine.set_muted(a.id(), true);
    b.engine.set_muted(b.id(), true);
    // Only C still makes a sound.
    a.hears(true).await;
    b.hears(true).await;
    c.hears(false).await;

    // Refusing tells the others, and nobody counts as there.
    a.engine.add_people(a.id(), vec![person(3)]);
    d.rings(false).await;
    d.engine.hang_up(d.id());
    d.until(CallPhase::Ended(EndReason::Declined)).await;
    eventually(|| server.sent(3) == [12436]).await;
    a.sees(3, |m| m.state == MemberState::Absent).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn giving_up_and_other_devices() {
    let (server, mut phones) = phones::<3>();
    let [a, b, c] = &mut phones;
    // An app without group calls leaves them alone.
    c.app.group.off.store(true, Ordering::Relaxed);
    a.engine.start_group(group(&[1, 2]), true).unwrap();
    b.rings(true).await;
    a.until(CallPhase::Ringing).await;
    a.engine.hang_up(a.id());
    b.until(CallPhase::Ended(EndReason::Missed)).await;
    a.until(CallPhase::Ended(EndReason::HungUp)).await;
    eventually(|| server.sent(0).ends_with(&[12437])).await;
    assert!(c.updates.try_recv().is_err());
    assert!(lock(&a.app.camera).is_none());

    // The second is what came on 2026-12-23 when the user's phone answered; which of its ids is
    // ours the log does not say.
    for (act, own) in [
        ("group_answer", json!({"fromId": ID[1]})),
        (
            "group_end_call",
            json!({"reason": 1, "hostCall": ID[0], "userId": ID[1], "fromId": ID[0], "status": 0}),
        ),
        (
            "group_end_call",
            json!({"reason": 1, "userId": ID[1], "fromId": ID[1]}),
        ),
        ("group_broadcast", json!({"userId": ID[1], "callState": 3})),
    ] {
        a.engine.start_group(group(&[1]), false).unwrap();
        b.rings(false).await;
        let mut own = own;
        own["id"] = json!(b.id());
        server.deliver(1, act, &own);
        b.until(CallPhase::Ended(EndReason::AnsweredElsewhere))
            .await;
        a.engine.hang_up(a.id());
        a.until(CallPhase::Ended(EndReason::HungUp)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_look_up_of_our_id_does_not_hold_the_call() {
    let (server, mut phones) = phones::<2>();
    let [a, b] = &mut phones;
    server.ids_unknown.store(true, Ordering::Relaxed);
    a.engine.start_group(group(&[1]), false).unwrap();
    b.rings(false).await;
    b.engine.hang_up(b.id());
    b.until(CallPhase::Ended(EndReason::Declined)).await;
    a.engine.hang_up(a.id());
    a.until(CallPhase::Ended(EndReason::HungUp)).await;

    a.engine.start_group(group(&[1]), false).unwrap();
    b.until(CallPhase::Ended(EndReason::Missed)).await;
}

#[tokio::test(start_paused = true)]
async fn nobody_comes() {
    let (server, mut phones) = phones::<2>();
    let [a, b] = &mut phones;
    a.engine.start_group(group(&[1]), false).unwrap();
    b.until(CallPhase::Ended(EndReason::Missed)).await;
    a.until(CallPhase::Ended(EndReason::NoAnswer)).await;
    eventually(|| server.sent(0).ends_with(&[12437])).await;
    assert!(server.sent(0).contains(&12097));
}
